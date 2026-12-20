//! The MQTT client of the simulated adapter over HTTP and a broker: the
//! settings (`/api/mqtt`), the connection with the last will, the discovery
//! and value topics of the replayed telegrams of a bound `wolf/cha`, what
//! happens when the broker drops the connection, when the settings change,
//! when the broker cannot be reached, and what survives a reboot. The broker
//! is a tiny one of this test on 127.0.0.1 (it answers CONNECT, records the
//! packets). See docs/standalone.md. TLS is not simulated.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ebus_decode::Definitions;
use ebus_decode::image::{self, Select};
use openebus_image::{keys, sign};
use openebus_sim::{Handle, Options, Sim};
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::{Value, json};

const TRUSTED_KEY: &str = include_str!("../../openebus-image/tests/fixtures/keys/a.pem");
/// A certificate as far as the adapter looks at it (the outer DER shape).
const CA_PEM: &str = "-----BEGIN CERTIFICATE-----\nMAMBAgM=\n-----END CERTIFICATE-----\n";

// ---------------------------------------------------------------------------
// The broker

/// What a client sent.
#[derive(Debug, Clone, PartialEq)]
enum Packet {
    Connect {
        client_id: String,
        keep_alive: u16,
        username: Option<String>,
        password: Option<String>,
        /// topic, payload, QoS, retain
        will: Option<(String, String, u8, bool)>,
    },
    Publish {
        topic: String,
        payload: String,
        qos: u8,
        retain: bool,
    },
    PingReq,
    Disconnect,
}

fn string(b: &[u8], at: &mut usize) -> String {
    let len = usize::from(u16::from_be_bytes([b[*at], b[*at + 1]]));
    let s = String::from_utf8_lossy(&b[*at + 2..*at + 2 + len]).into_owned();
    *at += 2 + len;
    s
}

/// The first packet in `buf` and its length; `None` if it is not complete.
/// (`openebus_mqtt::packet` decodes what a broker sends, not what a client
/// sends.)
fn decode(buf: &[u8]) -> Option<(Packet, usize)> {
    let first = *buf.first()?;
    let (mut len, mut n, mut shift) = (0usize, 1usize, 0);
    loop {
        let b = *buf.get(n)?;
        len |= usize::from(b & 0x7f) << shift;
        n += 1;
        shift += 7;
        if b & 0x80 == 0 {
            break;
        }
    }
    let body = buf.get(n..n + len)?;
    let packet = match first >> 4 {
        1 => {
            let mut at = 0;
            assert_eq!(string(body, &mut at), "MQTT");
            assert_eq!(body[at], 4, "MQTT 3.1.1");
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
            Packet::Connect {
                client_id,
                keep_alive,
                username,
                password,
                will,
            }
        }
        3 => {
            let mut at = 0;
            let qos = (first >> 1) & 3;
            let topic = string(body, &mut at);
            if qos > 0 {
                at += 2;
            }
            Packet::Publish {
                topic,
                payload: String::from_utf8_lossy(&body[at..]).into_owned(),
                qos,
                retain: first & 1 != 0,
            }
        }
        12 => Packet::PingReq,
        14 => Packet::Disconnect,
        t => panic!("unexpected packet type {t}"),
    };
    Some((packet, n + len))
}

/// One connection of a client.
#[derive(Debug, Default, Clone)]
struct Conn {
    packets: Vec<Packet>,
    opened: Option<Instant>,
}

impl Conn {
    fn publishes(&self) -> Vec<(&str, &str)> {
        self.packets
            .iter()
            .filter_map(|p| match p {
                Packet::Publish { topic, payload, .. } => Some((topic.as_str(), payload.as_str())),
                _ => None,
            })
            .collect()
    }

    fn payload(&self, topic: &str) -> Option<&str> {
        self.publishes()
            .into_iter()
            .rev()
            .find(|(t, _)| *t == topic)
            .map(|(_, p)| p)
    }
}

#[derive(Default)]
struct Shared {
    conns: Vec<Conn>,
    streams: Vec<TcpStream>,
    /// The CONNACK return code (0: accepted).
    code: u8,
}

/// An MQTT broker for one test.
struct Broker {
    addr: SocketAddr,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Broker {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (shared, stop) = (shared.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut threads = Vec::new();
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let index = {
                                let mut s = shared.lock().unwrap();
                                s.conns.push(Conn {
                                    opened: Some(Instant::now()),
                                    ..Conn::default()
                                });
                                s.streams.push(stream.try_clone().unwrap());
                                s.conns.len() - 1
                            };
                            let (shared, stop) = (shared.clone(), stop.clone());
                            threads.push(std::thread::spawn(move || {
                                serve(index, stream, &shared, &stop);
                            }));
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
                for t in threads {
                    let _ = t.join();
                }
            })
        };
        Self {
            addr,
            shared,
            stop,
            thread: Some(thread),
        }
    }

    fn port(&self) -> u16 {
        self.addr.port()
    }

    fn conns(&self) -> Vec<Conn> {
        self.shared.lock().unwrap().conns.clone()
    }

    /// The broker refuses connections with this return code.
    fn refuse(&self, code: u8) {
        self.shared.lock().unwrap().code = code;
    }

    /// Closes every connection (the broker went away).
    fn drop_connections(&self) {
        for s in &self.shared.lock().unwrap().streams {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Waits until `f` holds for the connections; the connections then.
    fn wait(&self, what: &str, f: impl Fn(&[Conn]) -> bool) -> Vec<Conn> {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let conns = self.conns();
            if f(&conns) {
                return conns;
            }
            assert!(Instant::now() < end, "{what}: {conns:#?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.drop_connections();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// One client connection: answers CONNECT and PINGREQ, records the packets.
fn serve(index: usize, mut stream: TcpStream, shared: &Mutex<Shared>, stop: &AtomicBool) {
    stream
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(_) => return,
        }
        while let Some((packet, used)) = decode(&buf) {
            buf.drain(..used);
            let code = {
                let mut s = shared.lock().unwrap();
                s.conns[index].packets.push(packet.clone());
                s.code
            };
            match packet {
                Packet::Connect { .. } => {
                    let _ = stream.write_all(&[0x20, 0x02, 0x00, code]);
                    if code != 0 {
                        return;
                    }
                }
                Packet::PingReq => {
                    let _ = stream.write_all(&[0xd0, 0x00]);
                }
                Packet::Disconnect => return,
                Packet::Publish { .. } => {}
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The adapter

fn testdata() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../testdata/definitions")
}

/// The definition image of `wolf/cha`, signed by the trusted key.
fn cha_file() -> Vec<u8> {
    let defs = Definitions::load_with_types(testdata().join("all.toml"), &["wolf/cha"]).unwrap();
    let image = image::write(defs.model(), Select::Type(0)).unwrap();
    sign::sign_blob(&image, &keys::parse_private_pem(TRUSTED_KEY).unwrap())
        .unwrap()
        .0
}

struct Adapter {
    sim: Handle,
    client: Client,
}

impl Adapter {
    /// A simulated adapter with a bus that sends a telegram every 10 ms.
    fn new() -> Self {
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let key = keys::key_id(&keys::parse_public_pem(TRUSTED_KEY).unwrap()).unwrap();
        let options = Options {
            replay_interval: Some(Duration::from_millis(10)),
            definitions_keys: vec![key],
            ..Options::default()
        };
        Self {
            sim: Sim::start_with(addr, options).unwrap(),
            client: Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
        }
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}{path}", self.sim.url()))
    }

    fn post(&self, path: &str, body: &Value) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.sim.url()))
            .header("Content-Type", "application/json")
            .body(body.to_string())
    }

    fn mqtt(&self) -> Value {
        let r = self.get("/api/mqtt").send().unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        r.json().unwrap()
    }

    fn set_mqtt(&self, update: &Value) -> Response {
        self.post("/api/mqtt", update).send().unwrap()
    }

    /// Changes the MQTT settings, which must be accepted.
    fn configure(&self, update: &Value) -> Value {
        let r = self.set_mqtt(update);
        assert_eq!(r.status(), StatusCode::OK, "{:?}", r.text());
        r.json().unwrap()
    }

    /// Waits for the MQTT status to satisfy `f`.
    fn wait_mqtt(&self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let status = self.mqtt();
            if f(&status) {
                return status;
            }
            assert!(Instant::now() < end, "{what}: {status}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Uploads `wolf/cha` and binds it to address 08 as "heatpump".
    fn bind_heatpump(&self) {
        let r = self
            .client
            .post(format!("{}/api/definitions", self.sim.url()))
            .header("Content-Type", "application/octet-stream")
            .body(cha_file())
            .send()
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{:?}", r.text());
        let r = self
            .post(
                "/api/devices",
                &json!([{"address": "08", "name": "heatpump", "type": "wolf/cha"}]),
            )
            .send()
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{:?}", r.text());
    }

    fn reboot(&self) {
        let before = self.sim.restarts();
        let r = self.post("/api/reboot", &json!({})).send().unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(self.sim.wait_restarts(before + 1), "no reboot");
    }
}

fn enable(broker: &Broker) -> Value {
    json!({"enabled": true, "host": "127.0.0.1", "port": broker.port()})
}

/// A port nothing listens on.
fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

// ---------------------------------------------------------------------------
// The tests

#[test]
fn the_settings_are_set_and_read_without_the_password() {
    let a = Adapter::new();
    let s = a.mqtt();
    assert_eq!(s["enabled"], false);
    assert_eq!(s["state"], "off");
    assert_eq!(s["port"], 1883);
    assert_eq!(s["base_topic"], "ebus");
    assert_eq!(s["password_set"], false);

    let set = a.configure(&json!({
        "host": "broker.test", "port": 8884, "username": "me", "password": "hunter2",
        "base_topic": "home/ebus", "discovery": false, "client_id": "mine",
    }));
    assert_eq!(set["host"], "broker.test");
    assert_eq!(set["password_set"], true);
    for status in [set, a.mqtt()] {
        assert_eq!(status["port"], 8884);
        assert_eq!(status["username"], "me");
        assert_eq!(status["base_topic"], "home/ebus");
        assert_eq!(status["discovery"], false);
        assert_eq!(status["client_id"], "mine");
        assert_eq!(status["state"], "off");
        assert!(
            !status.to_string().contains("hunter2"),
            "the password is never returned: {status}"
        );
        assert!(status.get("password").is_none());
    }
    // an empty password removes it, other fields stay
    let s = a.configure(&json!({"password": ""}));
    assert_eq!(s["password_set"], false);
    assert_eq!(s["username"], "me");
}

#[test]
fn bad_settings_are_refused() {
    let a = Adapter::new();
    for (update, why) in [
        (json!({"enabled": true}), "needs a broker host"),
        (json!({"host": "no good"}), "host must be"),
        (json!({"port": 0}), "port must be"),
        (json!({"base_topic": "a/#"}), "base_topic must be"),
        (json!({"client_id": "a b"}), "client_id must be"),
        (json!({"ca_cert": "junk"}), "ca_cert must be"),
    ] {
        let r = a.set_mqtt(&update);
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{update}");
        let body: Value = r.json().unwrap();
        assert!(body["error"].as_str().unwrap().contains(why), "{body}");
    }
    // nothing of it was taken
    assert_eq!(a.mqtt()["host"], "");
    assert_eq!(a.mqtt()["enabled"], false);
    let r = a
        .client
        .post(format!("{}/api/mqtt", a.sim.url()))
        .body("{")
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn it_connects_with_the_will_and_says_online() {
    let broker = Broker::start();
    let a = Adapter::new();
    let mut update = enable(&broker);
    update["username"] = json!("me");
    update["password"] = json!("hunter2");
    a.configure(&update);
    let conns = broker.wait("online", |c| {
        c.first()
            .is_some_and(|c| c.payload("ebus/status").is_some())
    });
    assert_eq!(
        conns[0].packets[0],
        Packet::Connect {
            client_id: "openebus-000001".into(),
            keep_alive: 60,
            username: Some("me".into()),
            password: Some("hunter2".into()),
            will: Some(("ebus/status".into(), "offline".into(), 1, true)),
        }
    );
    assert_eq!(
        conns[0].packets[1],
        Packet::Publish {
            topic: "ebus/status".into(),
            payload: "online".into(),
            qos: 0,
            retain: true,
        }
    );
    let s = a.wait_mqtt("connected", |s| s["state"] == "connected");
    assert!(s.get("last_error").is_none(), "{s}");
    assert!(s["connected_s"].as_u64().unwrap() < 5);

    // turning it off says goodbye the clean way: offline, then DISCONNECT
    a.configure(&json!({"enabled": false}));
    let conns = broker.wait("disconnect", |c| c[0].packets.contains(&Packet::Disconnect));
    assert_eq!(conns[0].payload("ebus/status"), Some("offline"));
    assert_eq!(
        a.wait_mqtt("off", |s| s["state"] == "off")["enabled"],
        false
    );
}

#[test]
fn discovery_and_values_of_the_bound_device_are_published() {
    let broker = Broker::start();
    let a = Adapter::new();
    a.bind_heatpump();
    a.configure(&enable(&broker));
    // everything checked below: the replay's telegrams arrive one by one, so
    // waiting for one topic alone races with the later ones
    let conns = broker.wait("the values", |c| {
        c.first().is_some_and(|c| {
            [
                "homeassistant/sensor/ebus_heatpump/outside_temp/config",
                "ebus/heatpump/outside_temp",
                "ebus/heatpump/water_temp",
                "ebus/heatpump/flow_temp",
                "ebus/heatpump/operating_mode/label",
            ]
            .iter()
            .all(|t| c.publishes().iter().any(|(topic, _)| topic == t))
        })
    });
    let c = &conns[0];
    // discovery: a retained config message for the sensor, with the topics
    let config: Value = serde_json::from_str(
        c.payload("homeassistant/sensor/ebus_heatpump/outside_temp/config")
            .unwrap_or_else(|| panic!("no discovery: {:?}", c.publishes())),
    )
    .unwrap();
    assert_eq!(config["state_topic"], "ebus/heatpump/outside_temp");
    assert_eq!(config["availability_topic"], "ebus/status");
    assert_eq!(config["unit_of_measurement"], "°C");
    assert!(
        config["origin"]["name"]
            .as_str()
            .unwrap()
            .starts_with("openebus"),
        "{config}"
    );
    // the replayed values, as the daemon's layout has them
    let temp: f64 = c
        .payload("ebus/heatpump/outside_temp")
        .unwrap()
        .parse()
        .unwrap();
    assert!((8.3..=9.3).contains(&temp), "{temp}");
    assert_eq!(c.payload("ebus/heatpump/water_temp"), Some("50"));
    assert_eq!(c.payload("ebus/heatpump/flow_temp"), Some("30"));
    // a labelled value has its label topic
    assert!(
        c.publishes()
            .iter()
            .any(|(t, _)| *t == "ebus/heatpump/operating_mode/label"),
        "{:?}",
        c.publishes()
    );
    // everything is retained, QoS 0
    for p in &c.packets[1..] {
        if let Packet::Publish {
            qos, retain, topic, ..
        } = p
        {
            assert!(*retain && *qos == 0, "{topic}");
        }
    }
    // the status counts them
    let s = a.wait_mqtt("published", |s| s["published"].as_u64().unwrap() > 10);
    assert_eq!(s["state"], "connected");
}

#[test]
fn everything_is_published_again_after_the_broker_drops_the_connection() {
    let broker = Broker::start();
    let a = Adapter::new();
    a.bind_heatpump();
    a.configure(&enable(&broker));
    broker.wait("first values", |c| {
        c.first()
            .is_some_and(|c| c.payload("ebus/heatpump/water_temp").is_some())
    });
    broker.drop_connections();
    // the client notices, waits a second, connects again, and sends it all
    let conns = broker.wait("the second connection", |c| {
        c.get(1).is_some_and(|c| {
            c.payload("ebus/status") == Some("online")
                && c.payload("ebus/heatpump/water_temp").is_some()
                && c.payload("homeassistant/sensor/ebus_heatpump/water_temp/config")
                    .is_some()
        })
    });
    // not a clean goodbye: the will is the broker's to publish
    assert!(!conns[0].packets.contains(&Packet::Disconnect));
    assert!(matches!(conns[1].packets[0], Packet::Connect { .. }));
    a.wait_mqtt("connected again", |s| s["state"] == "connected");
}

#[test]
fn a_settings_change_reconnects_with_the_new_ones() {
    let broker = Broker::start();
    let a = Adapter::new();
    a.bind_heatpump();
    a.configure(&enable(&broker));
    broker.wait("first values", |c| {
        c.first()
            .is_some_and(|c| c.payload("ebus/heatpump/water_temp").is_some())
    });

    a.configure(&json!({"base_topic": "home/e"}));
    let conns = broker.wait("the new topics", |c| {
        c.get(1).is_some_and(|c| {
            c.payload("home/e/status") == Some("online")
                && c.payload("home/e/heatpump/water_temp").is_some()
        })
    });
    // the old connection was left cleanly
    broker.wait("old one closed", |c| {
        c[0].packets.contains(&Packet::Disconnect)
    });
    assert!(conns[0].publishes().contains(&("ebus/status", "online")));
    let Packet::Connect { will, .. } = &conns[1].packets[0] else {
        panic!("{:?}", conns[1].packets[0]);
    };
    assert_eq!(will.as_ref().unwrap().0, "home/e/status");
    // saving the same again keeps the connection
    let n = broker.conns().len();
    a.configure(&json!({"base_topic": "home/e"}));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(broker.conns().len(), n);
}

#[test]
fn an_unreachable_broker_shows_an_error_and_a_working_one_is_used_at_once() {
    let a = Adapter::new();
    a.configure(&json!({"enabled": true, "host": "127.0.0.1", "port": closed_port()}));
    let s = a.wait_mqtt("error", |s| s["state"] == "error");
    assert_eq!(s["last_error"], "broker not reachable");
    assert_eq!(s["published"], 0);
    assert!(s.get("connected_s").is_none());

    // a change retries without waiting for the backoff
    let broker = Broker::start();
    let t = Instant::now();
    a.configure(&json!({"port": broker.port()}));
    a.wait_mqtt("connected", |s| s["state"] == "connected");
    assert!(t.elapsed() < Duration::from_secs(3));
    assert!(a.mqtt().get("last_error").is_none());
}

#[test]
fn a_refused_connection_is_retried_with_a_growing_backoff() {
    let broker = Broker::start();
    broker.refuse(5);
    let a = Adapter::new();
    a.configure(&enable(&broker));
    let s = a.wait_mqtt("refused", |s| s["state"] == "error");
    assert!(
        s["last_error"]
            .as_str()
            .unwrap()
            .starts_with("broker refused: "),
        "{s}"
    );
    // attempts after 1 s, then 2 s: three of them within about 3 seconds
    let conns = broker.wait("three attempts", |c| c.len() >= 3);
    let at = |i: usize| conns[i].opened.unwrap();
    let (first, second) = (at(1) - at(0), at(2) - at(1));
    assert!(
        first >= Duration::from_millis(900) && first < Duration::from_millis(1900),
        "{first:?}"
    );
    assert!(
        second >= Duration::from_millis(1900) && second < Duration::from_millis(3000),
        "{second:?}"
    );
    // a working broker is found at the next attempt
    broker.refuse(0);
    a.wait_mqtt("connected", |s| s["state"] == "connected");
}

#[test]
fn tls_is_not_simulated() {
    let broker = Broker::start();
    let a = Adapter::new();
    a.configure(&json!({"tls": true}));
    a.configure(&enable(&broker));
    let s = a.wait_mqtt("error", |s| s["state"] == "error");
    assert_eq!(s["last_error"], "TLS is not simulated");
    assert_eq!(s["tls"], true);
    assert!(broker.conns().is_empty());
}

#[test]
fn settings_and_the_ca_survive_a_reboot() {
    let broker = Broker::start();
    let a = Adapter::new();
    let mut update = enable(&broker);
    update["username"] = json!("me");
    update["password"] = json!("hunter2");
    update["base_topic"] = json!("home/e");
    update["ca_cert"] = json!(CA_PEM);
    let set = a.configure(&update);
    let fingerprint = set["ca_fingerprint"].as_str().unwrap().to_string();
    assert_eq!(fingerprint.len(), 95, "{fingerprint}");
    broker.wait("connected", |c| {
        c.first()
            .is_some_and(|c| c.payload("home/e/status").is_some())
    });

    a.reboot();
    let s = a.mqtt();
    assert_eq!(s["enabled"], true);
    assert_eq!(s["base_topic"], "home/e");
    assert_eq!(s["username"], "me");
    assert_eq!(s["password_set"], true);
    assert_eq!(s["ca_fingerprint"], fingerprint.as_str());
    // and it connects again by itself, with the stored password
    let conns = broker.wait("the connection after the reboot", |c| {
        c.iter()
            .skip(1)
            .any(|c| c.payload("home/e/status") == Some("online"))
    });
    let last = conns.iter().rev().find(|c| !c.packets.is_empty()).unwrap();
    assert!(matches!(
        &last.packets[0],
        Packet::Connect { password: Some(p), .. } if p == "hunter2"
    ));
    // the CA can be removed, which is stored as well
    let s = a.configure(&json!({"ca_cert": ""}));
    assert!(s.get("ca_fingerprint").is_none());
    a.reboot();
    assert!(a.mqtt().get("ca_fingerprint").is_none());
}
