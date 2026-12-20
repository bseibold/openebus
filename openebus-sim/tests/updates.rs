//! Updates of the simulated adapter over HTTP: the check, the install into
//! the RAM slot and the reboot into the new image, what the adapter refuses
//! (an unsigned or untrusted image, another channel), redirects, and the
//! device definitions from the server (the catalog, the download of what a
//! bound device needs). The update server is a tiny HTTP server of this
//! test on 127.0.0.1. See docs/updates.md, docs/definitions.md.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ebus_decode::Definitions;
use ebus_decode::image::{self, Select};
use openebus_image::sector::crc32;
use openebus_image::{keys, sign, synthetic};
use openebus_sim::image::{BOARD, BUILD_TIME, CHIP_ID, build_id};
use openebus_sim::{Handle, Options, Sim};
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::{Value, json};

/// Keys of the image crate's fixtures: `a` is trusted by the adapter, `b`
/// is not.
const KEY_A: &str = include_str!("../../openebus-image/tests/fixtures/keys/a.pem");
const KEY_B: &str = include_str!("../../openebus-image/tests/fixtures/keys/b.pem");

fn key_id(pem: &str) -> [u8; 32] {
    keys::key_id(&keys::parse_public_pem(pem).unwrap()).unwrap()
}

fn sign_with(file: &[u8], pem: &str) -> Vec<u8> {
    sign::sign(file, &keys::parse_private_pem(pem).unwrap())
        .unwrap()
        .0
}

// ---------------------------------------------------------------------------
// The update server

enum Reply {
    Ok(Vec<u8>),
    Redirect(String),
    Status(u16),
}

/// Serves what the test puts in its routes, one thread per connection, and
/// counts the requests.
struct Server {
    addr: SocketAddr,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (routes, requests, stop) = (routes.clone(), requests.clone(), stop.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let (routes, requests) = (routes.clone(), requests.clone());
                    std::thread::spawn(move || serve(stream, &routes, &requests));
                }
            })
        };
        Self {
            addr,
            routes,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    /// `http://127.0.0.1:port/updates`: the base URL the adapter is given.
    fn url(&self) -> String {
        format!("http://{}/updates", self.addr)
    }

    fn put(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.into(), reply);
    }

    fn serve(&self, path: &str, body: &[u8]) {
        self.put(path, Reply::Ok(body.to_vec()));
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // wake the accept
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(
    mut stream: TcpStream,
    routes: &Mutex<HashMap<String, Reply>>,
    requests: &Mutex<Vec<String>>,
) {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&head);
    let path = text
        .lines()
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .unwrap_or("")
        .to_string();
    requests.lock().unwrap().push(path.clone());
    let response = match routes.lock().unwrap().get(&path) {
        Some(Reply::Ok(body)) => {
            let mut r = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            r.extend_from_slice(body);
            r
        }
        Some(Reply::Redirect(to)) => format!(
            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_bytes(),
        Some(Reply::Status(code)) => {
            format!("HTTP/1.1 {code} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .into_bytes()
        }
        None => {
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
        }
    };
    let _ = stream.write_all(&response);
}

// ---------------------------------------------------------------------------
// Images and manifests

/// The new firmware's build: later than the simulator's.
const NEW_BUILD: u64 = BUILD_TIME + 86_400;

fn spec<'a>(channel: &'a str, version: &'a str, build_time: u64) -> synthetic::Spec<'a> {
    synthetic::Spec {
        board: BOARD,
        chip_id: CHIP_ID,
        version,
        channel,
        commit: "9a8b7c6d",
        build_time,
        ..synthetic::Spec::default()
    }
}

/// Images, made once (RSA is slow in debug builds).
struct Images {
    /// Version 2.0.0 of the `dev` channel, signed by the trusted key.
    good: Vec<u8>,
    /// The same, signed by a key nobody trusts.
    untrusted: Vec<u8>,
    /// The same, padded, with an empty signature sector.
    unsigned: Vec<u8>,
    /// Signed by the trusted key, but it says it is for `release`.
    release: Vec<u8>,
}

fn images() -> &'static Images {
    static I: OnceLock<Images> = OnceLock::new();
    I.get_or_init(|| {
        let plain = synthetic::image(&spec("dev", "2.0.0", NEW_BUILD));
        let mut unsigned = plain.clone();
        unsigned.resize(unsigned.len().next_multiple_of(4096) + 4096, 0xff);
        Images {
            good: sign_with(&plain, KEY_A),
            untrusted: sign_with(&plain, KEY_B),
            unsigned,
            release: sign_with(
                &synthetic::image(&spec("release", "2.0.0", NEW_BUILD)),
                KEY_A,
            ),
        }
    })
}

/// The manifest of `image` for `channel` (what `openebus image publish`
/// writes from the image's metadata).
fn manifest(image: &[u8], channel: &str, version: &str, build_time: u64) -> Vec<u8> {
    json!({
        "format": 1,
        "board": BOARD,
        "channel": channel,
        "version": version,
        "build_time": build_time,
        "secure_version": 0,
        "commit": "9a8b7c6d",
        "size": image.len(),
        "crc32": crc32(image),
        "file": "fw.bin",
    })
    .to_string()
    .into_bytes()
}

const MANIFEST: &str = "/updates/sim/dev/manifest.json";
const FILE: &str = "/updates/sim/dev/fw.bin";

/// Offers `image` (version 2.0.0, `dev`) on the server.
fn offer(server: &Server, image: &[u8]) {
    server.serve(MANIFEST, &manifest(image, "dev", "2.0.0", NEW_BUILD));
    server.serve(FILE, image);
}

// ---------------------------------------------------------------------------
// The adapter

struct Adapter {
    sim: Handle,
    client: Client,
}

impl Adapter {
    /// An adapter that trusts key A, with `server` as the update server.
    fn new(server: Option<String>) -> Self {
        let options = Options {
            replay_interval: Some(Duration::from_millis(10)),
            firmware_keys: vec![key_id(KEY_A)],
            definitions_keys: vec![key_id(KEY_A)],
            update_server: server,
            ..Options::default()
        };
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        Self {
            sim: Sim::start_with(addr, options).unwrap(),
            client: Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
        }
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}{path}", self.sim.url()))
    }

    fn get_json(&self, path: &str) -> Value {
        let r = self.get(path).send().unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        r.json().unwrap()
    }

    fn post(&self, path: &str, body: &Value) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.sim.url()))
            .header("Content-Type", "application/json")
            .body(body.to_string())
    }

    fn check(&self) -> Response {
        self.post("/api/updates/check", &json!({})).send().unwrap()
    }

    /// The `updates` object after a check.
    fn checked(&self) -> Value {
        let r = self.check();
        assert_eq!(r.status(), StatusCode::OK);
        r.json().unwrap()
    }

    fn updates(&self) -> Value {
        self.get_json("/api/updates")
    }

    /// Waits until `f` holds for the `updates` object.
    fn wait_updates(&self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let u = self.updates();
            if f(&u) {
                return u;
            }
            assert!(Instant::now() < end, "{what}: {u}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn firmware(&self) -> Value {
        self.get_json("/api/status")["firmware"].clone()
    }
}

// ---------------------------------------------------------------------------
// Firmware

#[test]
fn without_a_server_there_is_nothing_to_check() {
    let a = Adapter::new(None);
    let u = a.updates();
    assert_eq!(u["server"], "");
    assert_eq!(u["channel"], "dev");
    assert_eq!(u["last_result"], Value::Null);
    let r = a.check();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    // and a server can be set
    let server = Server::start();
    offer(&server, &images().good);
    let r = a
        .post("/api/updates", &json!({"server": server.url()}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(a.checked()["last_result"], "available");
    // TLS is not simulated (https)
    let r = a
        .post("/api/updates", &json!({"server": "https://127.0.0.1/x"}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let u = a.checked();
    assert_eq!(u["last_result"], "error");
    assert_eq!(u["last_error"], "TLS is not simulated");
}

#[test]
fn a_check_finds_the_update() {
    let server = Server::start();
    offer(&server, &images().good);
    let a = Adapter::new(Some(server.url()));
    assert_eq!(a.updates()["default_server"], server.url());
    let u = a.checked();
    assert_eq!(u["last_result"], "available");
    assert_eq!(u["last_error"], Value::Null);
    assert_eq!(u["available"]["version"], "2.0.0");
    assert_eq!(u["available"]["build_time"], NEW_BUILD);
    assert_eq!(u["available"]["channel"], "dev");
    assert_eq!(u["busy"], Value::Null);
    assert!(u["last_check"].is_u64());
    assert_eq!(server.requests(), [MANIFEST]);
    // the running firmware is the simulator's own
    let f = a.firmware();
    assert_eq!(f["board"], "sim");
    assert_eq!(f["build_time"], BUILD_TIME);
    assert_eq!(f["build"], build_id(BUILD_TIME));
}

#[test]
fn a_manifest_that_is_not_newer_means_up_to_date() {
    let server = Server::start();
    let old = synthetic::image(&spec("dev", "0.9.0", BUILD_TIME));
    server.serve(MANIFEST, &manifest(&old, "dev", "0.9.0", BUILD_TIME));
    let a = Adapter::new(Some(server.url()));
    let u = a.checked();
    assert_eq!(u["last_result"], "up-to-date");
    assert_eq!(u["available"], Value::Null);
}

#[test]
fn an_update_is_installed_and_the_adapter_runs_the_new_image_after_the_reboot() {
    let server = Server::start();
    let image = &images().good;
    offer(&server, image);
    let a = Adapter::new(Some(server.url()));
    let before = a.firmware();
    assert_eq!(before["signature"], "unsigned");

    let r = a.post("/api/updates/install", &json!({})).send().unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    // the install reboots the adapter
    assert!(a.sim.wait_restarts(1), "no reboot");

    let f = a.firmware();
    assert_eq!(f["version"], "2.0.0");
    assert_eq!(f["commit"], "9a8b7c6d");
    assert_eq!(f["channel"], "dev");
    assert_eq!(f["build_time"], NEW_BUILD);
    assert_eq!(f["build"], build_id(NEW_BUILD));
    assert_eq!(f["signature"]["signed_by"], json!(["key 1"]), "{f}");
    // no trial: the new image counts as confirmed at once
    assert_eq!(f["trial"], Value::Null);
    let status = a.get_json("/api/status");
    assert_eq!(status["memory"]["image_size"], image.len());
    // the server saw the manifest and the image, once each
    assert_eq!(server.requests(), [MANIFEST, FILE]);

    // the new boot has no memory of the install, and is up to date
    let u = a.updates();
    assert_eq!(u["last_result"], Value::Null);
    let u = a.checked();
    assert_eq!(u["last_result"], "up-to-date");
    // a second reboot keeps the image
    let before = a.sim.restarts();
    let r = a.post("/api/reboot", &json!({})).send().unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(a.sim.wait_restarts(before + 1));
    assert_eq!(a.firmware()["version"], "2.0.0");
}

#[test]
fn an_unsigned_image_is_refused() {
    let server = Server::start();
    offer(&server, &images().unsigned);
    let a = Adapter::new(Some(server.url()));
    let r = a.post("/api/updates/install", &json!({})).send().unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let u = a.wait_updates("refused", |u| u["last_result"] == "error");
    assert!(
        u["last_error"].as_str().unwrap().contains("not signed"),
        "{u}"
    );
    assert_eq!(u["busy"], Value::Null);
    assert_eq!(server.requests(), [MANIFEST, FILE]);
    // nothing was installed: no reboot, the same firmware
    assert_eq!(a.sim.restarts(), 0);
    assert_eq!(a.firmware()["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn an_image_signed_by_an_untrusted_key_is_refused() {
    let server = Server::start();
    offer(&server, &images().untrusted);
    let a = Adapter::new(Some(server.url()));
    a.post("/api/updates/install", &json!({})).send().unwrap();
    let u = a.wait_updates("refused", |u| u["last_result"] == "error");
    assert!(u["last_error"].as_str().unwrap().contains("trusted"), "{u}");
    assert_eq!(a.sim.restarts(), 0);
    assert_eq!(a.firmware()["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn an_owner_key_makes_an_untrusted_image_trusted() {
    let server = Server::start();
    offer(&server, &images().untrusted);
    let a = Adapter::new(Some(server.url()));
    let id: String = key_id(KEY_B).iter().map(|b| format!("{b:02x}")).collect();
    // the owner confirms the new key with the button (the test presses it)
    let add = a.post(
        "/api/owner-keys",
        &json!({"add": {"id": id, "name": "mine"}}),
    );
    let adding = std::thread::spawn(move || add.send().unwrap().status());
    // a press before the request waits for it does nothing: repeat
    while !adding.is_finished() {
        a.sim.press_button();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(adding.join().unwrap(), StatusCode::OK);
    a.post("/api/updates/install", &json!({})).send().unwrap();
    assert!(a.sim.wait_restarts(1), "no reboot");
    assert_eq!(a.firmware()["version"], "2.0.0");
}

#[test]
fn a_manifest_for_another_channel_is_refused() {
    let server = Server::start();
    // the dev path offers a release manifest
    server.serve(
        MANIFEST,
        &manifest(&images().release, "release", "2.0.0", NEW_BUILD),
    );
    let a = Adapter::new(Some(server.url()));
    let u = a.checked();
    assert_eq!(u["last_result"], "error");
    assert_eq!(
        u["last_error"],
        "server offers an image for another channel"
    );
    assert_eq!(u["available"], Value::Null);
}

#[test]
fn an_image_that_says_another_channel_than_its_manifest_is_refused() {
    let server = Server::start();
    server.serve(
        MANIFEST,
        &manifest(&images().release, "dev", "2.0.0", NEW_BUILD),
    );
    server.serve(FILE, &images().release);
    let a = Adapter::new(Some(server.url()));
    a.post("/api/updates/install", &json!({})).send().unwrap();
    let u = a.wait_updates("refused", |u| u["last_result"] == "error");
    assert_eq!(
        u["last_error"],
        "image channel differs from the manifest or the selected channel"
    );
    assert_eq!(a.sim.restarts(), 0);
}

#[test]
fn the_channel_setting_selects_the_server_directory() {
    let server = Server::start();
    let mut beta = synthetic::image(&spec("beta", "2.0.0-beta", NEW_BUILD));
    // a signed image fills whole sectors
    beta.resize(beta.len().next_multiple_of(4096) + 4096, 0xff);
    server.serve(
        "/updates/sim/beta/manifest.json",
        &manifest(&beta, "beta", "2.0.0-beta", NEW_BUILD),
    );
    let a = Adapter::new(Some(server.url()));
    assert_eq!(
        a.checked()["last_error"],
        "not found on the server (HTTP 404)"
    );
    let r = a
        .post("/api/updates", &json!({"channel": "beta"}))
        .send()
        .unwrap();
    assert_eq!(r.json::<Value>().unwrap()["channel"], "beta");
    let u = a.checked();
    assert_eq!(u["last_result"], "available");
    assert_eq!(u["available"]["channel"], "beta");
    // the settings are kept over a reboot
    let before = a.sim.restarts();
    a.post("/api/reboot", &json!({})).send().unwrap();
    assert!(a.sim.wait_restarts(before + 1));
    assert_eq!(a.updates()["channel"], "beta");
    assert_eq!(a.updates()["server_setting"], "");
}

#[test]
fn a_redirect_is_followed() {
    let server = Server::start();
    server.put(MANIFEST, Reply::Redirect("/mirror/manifest.json".into()));
    server.serve(
        "/mirror/manifest.json",
        &manifest(&images().good, "dev", "2.0.0", NEW_BUILD),
    );
    let a = Adapter::new(Some(server.url()));
    let u = a.checked();
    assert_eq!(u["last_result"], "available");
    assert_eq!(server.requests(), [MANIFEST, "/mirror/manifest.json"]);
    // endless redirects end
    server.put(MANIFEST, Reply::Redirect(MANIFEST.into()));
    let u = a.checked();
    assert_eq!(u["last_error"], "too many redirects");
}

#[test]
fn a_server_error_is_shown_in_the_status() {
    let server = Server::start();
    server.put(MANIFEST, Reply::Status(500));
    let a = Adapter::new(Some(server.url()));
    let u = a.checked();
    assert_eq!(u["last_result"], "error");
    assert_eq!(u["last_error"], "server answered HTTP 500");
    assert_eq!(u["available"], Value::Null);
    // the same in the status of the adapter
    assert_eq!(
        a.get_json("/api/status")["updates"]["last_error"],
        "server answered HTTP 500"
    );
    // a server that is not there
    let gone = {
        let s = Server::start();
        s.url()
    };
    let r = a
        .post("/api/updates", &json!({"server": gone}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(a.checked()["last_error"], "could not connect to the server");
    let r = a
        .post(
            "/api/updates",
            &json!({"server": "http://no-such-host.invalid/x"}),
        )
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(a.checked()["last_error"], "server name not found");
}

// ---------------------------------------------------------------------------
// Device definitions

fn testdata() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../testdata/definitions")
}

/// The signed definition image of `wolf/cha`.
fn cha_file() -> Vec<u8> {
    let defs = Definitions::load_with_types(testdata().join("all.toml"), &["wolf/cha"]).unwrap();
    let image = image::write(defs.model(), Select::Type(0)).unwrap();
    sign::sign_blob(&image, &keys::parse_private_pem(KEY_A).unwrap())
        .unwrap()
        .0
}

const INDEX: &str = "/updates/definitions/v1/index.json";
const CHA: &str = "/updates/definitions/v1/wolf/cha.oedf";

fn index() -> Vec<u8> {
    json!({"version": 1, "types": [
        {"name": "wolf/cha", "title": "Wolf CHA", "description": "heat pump"},
        {"name": "acme/other", "title": "Other"},
    ]})
    .to_string()
    .into_bytes()
}

#[test]
fn the_catalog_is_fetched_from_the_server() {
    let server = Server::start();
    server.serve(INDEX, &index());
    let a = Adapter::new(Some(server.url()));
    let library = a.get_json("/api/library");
    assert_eq!(library["catalog"], true);
    let names: Vec<&str> = library["types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["acme/other", "wolf/cha"]);
    assert_eq!(library["types"][1]["title"], "Wolf CHA");
    assert_eq!(library["types"][1]["installed"], false);
    // fresh: not asked again
    a.get_json("/api/library");
    assert_eq!(server.requests(), [INDEX]);
}

#[test]
fn an_unreachable_catalog_leaves_the_library_without_it() {
    let server = Server::start();
    let a = Adapter::new(Some(server.url()));
    let library = a.get_json("/api/library");
    assert_eq!(library["catalog"], false);
    assert_eq!(library["types"], json!([]));
}

#[test]
fn the_definition_of_a_bound_device_is_downloaded_and_decodes_its_values() {
    let server = Server::start();
    server.serve(INDEX, &index());
    server.serve(CHA, &cha_file());
    let a = Adapter::new(Some(server.url()));
    a.get_json("/api/library");
    let r = a
        .post(
            "/api/devices",
            &json!([{"address": "08", "name": "heatpump", "type": "wolf/cha"}]),
        )
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    // the adapter fetches it by itself
    let end = Instant::now() + Duration::from_secs(20);
    while a.get_json("/api/definitions")["missing"] != json!([]) {
        assert!(Instant::now() < end, "{}", a.get_json("/api/definitions"));
        std::thread::sleep(Duration::from_millis(20));
    }
    let defs = a.get_json("/api/definitions");
    assert_eq!(defs["installed"][0]["name"], "wolf/cha");
    assert_eq!(server.requests(), [INDEX, CHA]);
    // and the telegrams of the simulated bus decode
    let end = Instant::now() + Duration::from_secs(10);
    let outside = loop {
        let values = a.get_json("/api/values")["values"].clone();
        if let Some(v) = values
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == "outside_temp")
        {
            break v.clone();
        }
        assert!(Instant::now() < end, "no outside temperature");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(outside["device"], "heatpump");
    assert_eq!(outside["unit"], "°C");
    // the definition survives a reboot
    let before = a.sim.restarts();
    a.post("/api/reboot", &json!({})).send().unwrap();
    assert!(a.sim.wait_restarts(before + 1));
    assert_eq!(
        a.get_json("/api/definitions")["installed"][0]["name"],
        "wolf/cha"
    );
    assert_eq!(a.get_json("/api/library")["types"][1]["installed"], true);
}

#[test]
fn a_definition_download_can_be_asked_for_and_its_failure_is_shown() {
    let server = Server::start();
    let a = Adapter::new(Some(server.url()));
    // nothing on the server: the answer is in the status of the types
    let r = a
        .post("/api/definitions/download", &json!({"types": ["wolf/cha"]}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let end = Instant::now() + Duration::from_secs(20);
    let defs = loop {
        let defs = a.get_json("/api/definitions");
        if defs["problems"].as_array().is_some_and(|p| !p.is_empty()) {
            break defs;
        }
        assert!(Instant::now() < end, "{defs}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(defs["problems"][0]["name"], "wolf/cha");
    assert!(
        defs["problems"][0]["error"]
            .as_str()
            .unwrap()
            .contains("not found"),
        "{defs}"
    );
    // a file signed by a key nobody trusts is not installed
    let defs_image = {
        let d = Definitions::load_with_types(testdata().join("all.toml"), &["wolf/cha"]).unwrap();
        image::write(d.model(), Select::Type(0)).unwrap()
    };
    server.serve(
        CHA,
        &sign::sign_blob(&defs_image, &keys::parse_private_pem(KEY_B).unwrap())
            .unwrap()
            .0,
    );
    let r = a
        .post("/api/definitions/download", &json!({"types": ["wolf/cha"]}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    std::thread::sleep(Duration::from_millis(500));
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let defs = a.get_json("/api/definitions");
        let problem = defs["problems"][0]["error"].as_str().unwrap_or("");
        if !problem.contains("not found") && !problem.is_empty() {
            assert_eq!(defs["installed"], json!([]));
            break;
        }
        assert!(Instant::now() < end, "{defs}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
