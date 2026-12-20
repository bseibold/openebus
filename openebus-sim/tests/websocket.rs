//! The WebSocket API (`/ws`) and the log (`/api/log`) of the simulated
//! adapter, with a real WebSocket client (see docs/websocket-api.md).

use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use openebus_api::auth::{self as proto, Scheme};
use openebus_sim::{Handle, Options, Sim};
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::Message;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error, WebSocket};

const PASSWORD: &str = "correct horse battery";

/// A bus without telegrams of its own: the tests see only what they cause.
fn quiet() -> Options {
    Options {
        replay_interval: None,
        ..Options::default()
    }
}

struct Adapter {
    sim: Handle,
}

impl Adapter {
    fn new(options: Options) -> Self {
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        Self {
            sim: Sim::start_with(addr, options).unwrap(),
        }
    }

    fn connect(&self) -> Result<Client, Error> {
        self.connect_with(|_| {})
    }

    fn connect_with(
        &self,
        headers: impl FnOnce(&mut tungstenite::http::Request<()>),
    ) -> Result<Client, Error> {
        let mut request = format!("ws://{}/ws", self.sim.addr())
            .into_client_request()
            .unwrap();
        headers(&mut request);
        let stream = TcpStream::connect(self.sim.addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let (ws, _) =
            tungstenite::client(request, MaybeTlsStream::Plain(stream)).map_err(|e| match e {
                tungstenite::HandshakeError::Failure(e) => e,
                tungstenite::HandshakeError::Interrupted(_) => Error::ConnectionClosed,
            })?;
        Ok(Client { ws })
    }

    /// Connects, waits for the room if the limit is reached right now.
    fn connect_eventually(&self) -> Client {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            match self.connect() {
                Ok(c) => return c,
                Err(e) if Instant::now() < end => {
                    let _ = e;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("no connection: {e}"),
            }
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.sim.url())
    }

    fn get(&self, path: &str) -> reqwest::blocking::Response {
        reqwest::blocking::get(self.url(path)).unwrap()
    }

    fn post(&self, path: &str, body: &Value) -> reqwest::blocking::Response {
        reqwest::blocking::Client::new()
            .post(self.url(path))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .unwrap()
    }
}

struct Client {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
}

impl Client {
    fn send(&mut self, msg: Value) {
        self.ws.send(Message::text(msg.to_string())).unwrap();
    }

    /// The next JSON message.
    fn recv(&mut self) -> Value {
        loop {
            match self.ws.read().unwrap() {
                Message::Text(t) => return serde_json::from_str(t.as_str()).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    /// Reads until a message satisfies `pred`.
    fn until(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..500 {
            let m = self.recv();
            if pred(&m) {
                return m;
            }
        }
        panic!("no {what}");
    }

    /// Reads until a message of this type.
    fn of_type(&mut self, kind: &str) -> Value {
        self.until(kind, |m| m["type"] == kind)
    }

    fn set_tx(&mut self, on: bool) {
        self.send(json!({"type": "set_config", "tx_enabled": on}));
    }

    /// A `send` of `08 50 22 cc0c00` (the outside temperature of the
    /// replay's Wolf CHA) with id `id`.
    fn send_outside_temp(&mut self, id: u32) {
        self.send(
            json!({"type": "send", "id": id, "dst": "08", "pb": "50", "sb": "22", "data": "cc0c00"}),
        );
    }

    fn login(&mut self) {
        self.send(json!({"type": "login_challenge"}));
        let c = self.of_type("challenge");
        let scheme = Scheme::from_name(c["scheme"].as_str().unwrap()).unwrap();
        let salt = proto::unhex(c["salt"].as_str().unwrap()).unwrap();
        let nonce = proto::unhex(c["nonce"].as_str().unwrap()).unwrap();
        let key = proto::derive(
            scheme,
            PASSWORD,
            &salt,
            c["iterations"].as_u64().unwrap() as u32,
        );
        let proof = proto::hex(&proto::login_proof(&key, &nonce));
        self.send(json!({"type": "login_proof", "nonce": c["nonce"], "proof": proof}));
    }
}

fn basic_header(password: &str) -> HeaderValue {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = format!(":{password}");
    let mut out = String::new();
    for chunk in input.as_bytes().chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    HeaderValue::from_str(&format!("Basic {out}")).unwrap()
}

#[test]
fn hello_and_status_on_connect() {
    let a = Adapter::new(quiet());
    let mut c = a.connect().unwrap();
    let hello = c.recv();
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["protocol"], openebus_api::PROTOCOL_VERSION);
    assert_eq!(hello["board"], "sim");
    assert_eq!(hello["login_required"], false);
    assert_eq!(hello["config"]["tx_enabled"], false);
    // no bus: no signal
    assert_eq!(c.recv(), json!({"type": "status", "signal": false}));
    c.send(json!({"type": "get_config"}));
    assert_eq!(c.recv()["type"], "config");
}

#[test]
fn replay_telegrams_arrive_as_events() {
    let a = Adapter::new(Options {
        replay_interval: Some(Duration::from_millis(10)),
        ..Options::default()
    });
    let mut c = a.connect().unwrap();
    assert_eq!(c.recv()["type"], "hello");
    assert_eq!(c.recv(), json!({"type": "status", "signal": true}));
    let t = c.of_type("telegram");
    assert_eq!(t["src"], "30");
    assert_eq!(t["dst"], "08");
    // the whole replay comes by, the identification and the broadcast too
    let seen = c.until("the date broadcast", |m| {
        m["type"] == "telegram" && m["dst"] == "fe"
    });
    assert_eq!(seen["pb"], "07");
    let temp = c.until("outside temperature", |m| {
        m["type"] == "telegram" && m["data"] == "cc0c00"
    });
    assert_eq!(temp["response"].as_str().unwrap().len(), 4);
    // decoded and counted, too
    let status: Value = a.get("/api/status").json().unwrap();
    assert!(status["bus"]["decoded"].as_u64().unwrap() > 0);
    assert_eq!(status["bus"]["signal"], true);
}

#[test]
fn a_send_to_a_known_device_is_answered() {
    let a = Adapter::new(quiet());
    let mut c = a.connect().unwrap();
    c.of_type("status");
    // sending is off after the installation
    c.send_outside_temp(1);
    let r = c.of_type("result");
    assert_eq!(
        r,
        json!({"type": "result", "id": 1, "ok": false, "error": "tx_disabled"})
    );

    c.set_tx(true);
    assert_eq!(c.of_type("config")["tx_enabled"], true);
    let own = c_config_address(&mut c);
    c.send_outside_temp(2);
    // the telegram is on the bus for everybody (ours, with the response)
    // before the result of the request
    let t = c.of_type("telegram");
    assert_eq!(t["dst"], "08");
    assert_eq!(t["data"], "cc0c00");
    assert_eq!(t["response"], "5300");
    assert_eq!(t["src"], own);
    let r = c.of_type("result");
    assert_eq!(
        r,
        json!({"type": "result", "id": 2, "ok": true, "response": "5300"})
    );

    // the identification of the replay
    c.send(json!({"type": "send", "id": 3, "dst": "08", "pb": "07", "sb": "04"}));
    let r = c.of_type("result");
    assert_eq!(r["id"], 3);
    assert_eq!(r["response"], "19012900400401600000");
    // a broadcast needs no answer
    c.send(json!({"type": "send", "id": 4, "dst": "fe", "pb": "07", "sb": "00", "data": "00"}));
    assert_eq!(
        c.of_type("result"),
        json!({"type": "result", "id": 4, "ok": true})
    );

    // counted in the status
    let status: Value = a.get("/api/status").json().unwrap();
    assert_eq!(status["bus"]["sent_ok"], 3);
    // (refused before the bus, like with sending off, is not a failure)
    assert_eq!(status["bus"]["sent_failed"], 0);
}

fn c_config_address(c: &mut Client) -> Value {
    c.send(json!({"type": "get_config"}));
    c.of_type("config")["address"].clone()
}

#[test]
fn a_send_nobody_answers_fails() {
    let a = Adapter::new(quiet());
    let mut c = a.connect().unwrap();
    c.set_tx(true);
    c.of_type("config");
    // no such device
    c.send(json!({"type": "send", "id": 1, "dst": "15", "pb": "07", "sb": "04"}));
    assert_eq!(
        c.of_type("result"),
        json!({"type": "result", "id": 1, "ok": false, "error": "no_ack"})
    );
    // a device that is there, but not this message
    c.send(json!({"type": "send", "id": 2, "dst": "08", "pb": "50", "sb": "22", "data": "cc9999"}));
    assert_eq!(c.of_type("result")["error"], "no_ack");
    // the adapter's own address
    let own = c_config_address(&mut c);
    c.send(json!({"type": "send", "id": 3, "dst": own, "pb": "07", "sb": "04"}));
    assert_eq!(c.of_type("result")["error"], "own_address");
    // malformed
    c.send(json!({"type": "send", "id": 4, "dst": "aa", "pb": "07", "sb": "04"}));
    assert_eq!(c.of_type("result")["error"], "invalid");

    let status: Value = a.get("/api/status").json().unwrap();
    assert_eq!(status["bus"]["sent_ok"], 0);
    assert_eq!(status["bus"]["sent_failed"], 2);
    assert_eq!(status["bus"]["send_failures"]["no_ack"], 2);
}

#[test]
fn results_go_to_the_asking_client_only() {
    let a = Adapter::new(quiet());
    let mut one = a.connect().unwrap();
    let mut two = a.connect().unwrap();
    one.set_tx(true);
    // the settings are broadcast
    assert_eq!(one.of_type("config")["tx_enabled"], true);
    assert_eq!(two.of_type("config")["tx_enabled"], true);
    one.send_outside_temp(9);
    assert_eq!(one.of_type("result")["id"], 9);
    // the other sees the telegram, not the result
    let t = two.until("telegram or result", |m| {
        m["type"] == "telegram" || m["type"] == "result"
    });
    assert_eq!(t["type"], "telegram");
}

#[test]
fn a_password_protects_sending_and_settings() {
    let a = Adapter::new(quiet());
    assert!(
        a.post("/api/password", &json!({"password": PASSWORD}))
            .status()
            .is_success()
    );
    let mut c = a.connect().unwrap();
    assert_eq!(c.recv()["login_required"], true);
    c.of_type("status");
    // reading is open, writing is not
    c.send(json!({"type": "get_config"}));
    assert_eq!(c.of_type("config")["tx_enabled"], false);
    c.set_tx(true);
    let e = c.of_type("error");
    assert_eq!(e["error"], "unauthorized");
    c.send_outside_temp(1);
    assert_eq!(
        c.of_type("result"),
        json!({"type": "result", "id": 1, "ok": false, "error": "unauthorized"})
    );
    // a wrong proof does not help
    c.send(json!({"type": "login_proof", "nonce": "00", "proof": "00"}));
    assert_eq!(c.of_type("error")["error"], "unauthorized");

    // after the login both work
    c.login();
    assert_eq!(c.of_type("config")["tx_enabled"], false);
    c.set_tx(true);
    assert_eq!(c.of_type("config")["tx_enabled"], true);
    c.send_outside_temp(2);
    let r = c.of_type("result");
    assert_eq!(
        (r["ok"].clone(), r["response"].clone()),
        (json!(true), json!("5300"))
    );
}

#[test]
fn http_basic_on_the_upgrade_is_a_login() {
    let a = Adapter::new(quiet());
    assert!(
        a.post("/api/password", &json!({"password": PASSWORD}))
            .status()
            .is_success()
    );
    let mut c = a
        .connect_with(|r| {
            r.headers_mut()
                .insert("Authorization", basic_header(PASSWORD));
        })
        .unwrap();
    assert_eq!(c.recv()["login_required"], false);
    c.set_tx(true);
    assert_eq!(c.of_type("config")["tx_enabled"], true);
    // a wrong password is as none
    let mut c = a
        .connect_with(|r| {
            r.headers_mut()
                .insert("Authorization", basic_header("wrong"));
        })
        .unwrap();
    assert_eq!(c.recv()["login_required"], true);
}

#[test]
fn bad_messages_get_errors() {
    let a = Adapter::new(quiet());
    let mut c = a.connect().unwrap();
    c.of_type("status");
    c.ws.send(Message::text("not json")).unwrap();
    assert_eq!(c.recv()["error"], "invalid");
    c.ws.send(Message::binary(vec![1, 2, 3])).unwrap();
    assert_eq!(c.recv()["error"], "invalid");
    // still alive; the ping is answered by the client library
    c.ws.send(Message::Ping(vec![1].into())).unwrap();
    c.send(json!({"type": "get_config"}));
    assert_eq!(c.of_type("config")["type"], "config");
}

#[test]
fn the_number_of_clients_is_limited() {
    let a = Adapter::new(quiet());
    let mut clients: Vec<Client> = (0..5).map(|_| a.connect().unwrap()).collect();
    for c in &mut clients {
        assert_eq!(c.recv()["type"], "hello");
    }
    // the sixth gets 503, not a WebSocket
    match a.connect() {
        Err(Error::Http(response)) => assert_eq!(response.status().as_u16(), 503),
        Err(e) => panic!("unexpected {e}"),
        Ok(_) => panic!("a sixth client"),
    }
    // plain HTTP still works
    assert!(a.get("/api/status").status().is_success());

    // a client that closes properly makes room
    let mut gone = clients.pop().unwrap();
    gone.ws.close(None).unwrap();
    loop {
        match gone.ws.read() {
            Ok(_) => {}
            Err(Error::ConnectionClosed | Error::AlreadyClosed) => break,
            Err(e) => panic!("{e}"),
        }
    }
    let mut sixth = a.connect_eventually();
    assert_eq!(sixth.recv()["type"], "hello");
    // so does one that just goes away
    drop(clients.pop());
    let mut seventh = a.connect_eventually();
    assert_eq!(seventh.recv()["type"], "hello");
}

#[test]
fn a_close_is_answered() {
    let a = Adapter::new(quiet());
    let mut c = a.connect().unwrap();
    c.of_type("status");
    c.ws.close(None).unwrap();
    // the adapter answers with its own close, then the connection ends
    loop {
        match c.ws.read() {
            Ok(_) => {}
            Err(Error::ConnectionClosed | Error::AlreadyClosed) => break,
            Err(e) => panic!("{e}"),
        }
    }
}

#[test]
fn the_log_has_the_lines_of_the_simulator() {
    let a = Adapter::new(quiet());
    let mut c = a.connect().unwrap();
    c.of_type("status");
    drop(c);
    let r = a.get("/api/log");
    assert!(r.status().is_success());
    let text = r.text().unwrap();
    assert!(text.contains("settings:"), "{text}");
    assert!(text.contains(" INFO  API client "), "{text}");
    assert!(text.contains("connected"), "{text}");
    // timestamp, level, message
    let line = text.lines().find(|l| l.contains("API client")).unwrap();
    let (stamp, _) = line.trim_start().split_once(' ').unwrap();
    assert!(stamp.contains('.'), "{line}");
}
