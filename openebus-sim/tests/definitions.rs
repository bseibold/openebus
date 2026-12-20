//! Device definitions, device bindings and decoded values of the simulated
//! adapter over HTTP: a signed definition of `testdata/definitions/wolf/
//! cha.toml` is uploaded, a device bound to address 08, and the telegrams of
//! the simulated bus (the replay of `openebus_device::replay`) decode to
//! values. See docs/definitions.md, docs/websocket-api.md. The downloads
//! from an update server are in `updates.rs`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ebus_decode::Definitions;
use ebus_decode::image::{self, Select};
use openebus_image::{keys, sign};
use openebus_sim::{Handle, Options, Sim};
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::{Value, json};

/// Keys of the image crate's fixtures: the trusted one signs, the other is
/// not trusted by anything.
const TRUSTED_KEY: &str = include_str!("../../openebus-image/tests/fixtures/keys/a.pem");
const OTHER_KEY: &str = include_str!("../../openebus-image/tests/fixtures/keys/b.pem");

fn testdata() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../testdata/definitions")
}

/// The definition image of `wolf/cha`, as `openebus definitions build`
/// makes it: the device file compiled with the general files of the
/// definitions directory as base.
fn cha_image() -> Vec<u8> {
    let defs = Definitions::load_with_types(testdata().join("all.toml"), &["wolf/cha"]).unwrap();
    image::write(defs.model(), Select::Type(0)).unwrap()
}

/// `data` with a signature block of the key in `pem`.
fn signed(data: &[u8], pem: &str) -> Vec<u8> {
    sign::sign_blob(data, &keys::parse_private_pem(pem).unwrap())
        .unwrap()
        .0
}

fn key_id(pem: &str) -> [u8; 32] {
    keys::key_id(&keys::parse_public_pem(pem).unwrap()).unwrap()
}

struct Adapter {
    sim: Handle,
    client: Client,
}

impl Adapter {
    /// A simulated adapter with a bus that sends a telegram every 10 ms.
    fn new() -> Self {
        Self::with(Some(Duration::from_millis(10)))
    }

    fn with(replay_interval: Option<Duration>) -> Self {
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let options = Options {
            replay_interval,
            definitions_keys: vec![key_id(TRUSTED_KEY)],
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

    fn upload(&self, file: &[u8]) -> Response {
        self.client
            .post(format!("{}/api/definitions", self.sim.url()))
            .header("Content-Type", "application/octet-stream")
            .body(file.to_vec())
            .send()
            .unwrap()
    }

    fn bind(&self, devices: &Value) -> Response {
        self.post("/api/devices", devices).send().unwrap()
    }

    fn reboot(&self) {
        let before = self.sim.restarts();
        let r = self.post("/api/reboot", &json!({})).send().unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(self.sim.wait_restarts(before + 1), "no reboot");
    }

    fn installed(&self) -> Vec<String> {
        self.get_json("/api/definitions")["installed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap().to_string())
            .collect()
    }

    fn free(&self) -> u64 {
        self.get_json("/api/definitions")["free"].as_u64().unwrap()
    }

    /// The decoded values; waits for at least one (the bus is simulated).
    fn values_when_there_are_some(&self) -> Vec<Value> {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let values = self.get_json("/api/values")["values"]
                .as_array()
                .unwrap()
                .clone();
            if !values.is_empty() {
                return values;
            }
            assert!(Instant::now() < end, "no values decoded");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn outside_temp(values: &[Value]) -> Option<f64> {
    values
        .iter()
        .find(|v| v["name"] == "outside_temp")
        .map(|v| v["value"].as_f64().unwrap())
}

fn heatpump() -> Value {
    json!([{"address": "08", "name": "heatpump", "type": "wolf/cha"}])
}

#[test]
fn an_uploaded_definition_decodes_the_values_of_a_bound_device() {
    let a = Adapter::new();
    // the general definitions only: nothing installed, nothing bound
    let defs = a.get_json("/api/definitions");
    assert_eq!(defs["available"], true);
    assert_eq!(defs["installed"], json!([]));
    assert_eq!(a.get_json("/api/devices"), json!([]));
    assert!(
        a.get_json("/api/library")["types"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let r = a.upload(&signed(&cha_image(), TRUSTED_KEY));
    assert_eq!(r.status(), StatusCode::OK);
    let reply: Value = r.json().unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["name"], "wolf/cha");
    assert!(reply["bytes"].as_u64().unwrap() >= 4096);

    let defs = a.get_json("/api/definitions");
    let installed = defs["installed"].as_array().unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0]["name"], "wolf/cha");
    assert_eq!(installed[0]["title"], "Wolf CHA");
    assert_eq!(installed[0]["slot"], 0);
    assert_eq!(installed[0]["digest"].as_str().unwrap().len(), 64);
    assert_eq!(defs["missing"], json!([]));
    assert!(defs["free"].as_u64().unwrap() < defs["size"].as_u64().unwrap());
    let library = a.get_json("/api/library");
    assert_eq!(library["catalog"], false);
    assert_eq!(library["types"][0]["name"], "wolf/cha");
    assert_eq!(library["types"][0]["installed"], true);

    let r = a.bind(&heatpump());
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.json::<Value>().unwrap(), heatpump());
    assert_eq!(a.get_json("/api/devices"), heatpump());

    let outside = loop {
        let values = a.values_when_there_are_some();
        if let Some(v) = values.into_iter().find(|v| v["name"] == "outside_temp") {
            break v;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // the replay: 8.3 degrees plus a tenth per round
    let temp = outside["value"].as_f64().unwrap();
    assert!((8.3..=9.3).contains(&temp), "{temp}");
    assert_eq!(outside["device"], "heatpump");
    assert_eq!(outside["unit"], "°C");
    assert_eq!(outside["category"], "outside");
    let head = a.get_json("/api/values");
    assert_eq!(head["devices"], heatpump());
    assert!(
        head["categories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "outside")
    );
}

#[test]
fn the_outside_temperature_changes_every_round() {
    let a = Adapter::new();
    assert_eq!(a.upload(&cha_image()).status(), StatusCode::OK);
    assert_eq!(a.bind(&heatpump()).status(), StatusCode::OK);
    let end = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    while seen.len() < 2 {
        assert!(Instant::now() < end, "only {seen:?}");
        let values = a.get_json("/api/values")["values"]
            .as_array()
            .unwrap()
            .clone();
        if let Some(t) = outside_temp(&values)
            && !seen.contains(&t)
        {
            seen.push(t);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_device_may_be_bound_before_its_definition_is_there() {
    let a = Adapter::new();
    // a valid type name is accepted: the adapter would download it
    assert_eq!(a.bind(&heatpump()).status(), StatusCode::OK);
    let defs = a.get_json("/api/definitions");
    assert_eq!(defs["missing"], json!(["wolf/cha"]));
    // only the general definitions decode meanwhile
    std::thread::sleep(Duration::from_millis(300));
    let values = a.get_json("/api/values")["values"]
        .as_array()
        .unwrap()
        .clone();
    assert!(outside_temp(&values).is_none());

    assert_eq!(a.upload(&cha_image()).status(), StatusCode::OK);
    assert_eq!(a.get_json("/api/definitions")["missing"], json!([]));
    // the binding is the same, now with its type
    assert_eq!(a.get_json("/api/devices"), heatpump());
    let end = Instant::now() + Duration::from_secs(10);
    while outside_temp(
        &a.get_json("/api/values")["values"]
            .as_array()
            .unwrap()
            .clone(),
    )
    .is_none()
    {
        assert!(Instant::now() < end, "no outside temperature");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn bad_device_bindings_are_refused() {
    let a = Adapter::new();
    for (body, message) in [
        (
            json!([{"address": "08", "name": "a b"}]),
            "invalid device name",
        ),
        (
            json!([{"address": "08", "name": "a"}, {"address": "08", "name": "b"}]),
            "address 08 given twice",
        ),
        (
            json!([{"address": "08", "name": "a", "type": "Not A Type"}]),
            "unknown device type",
        ),
    ] {
        let r = a.bind(&body);
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{body}");
        let e: Value = r.json().unwrap();
        assert!(e["error"].as_str().unwrap().contains(message), "{e}");
    }
    assert_eq!(a.get_json("/api/devices"), json!([]));
}

#[test]
fn uploads_that_are_no_definition_are_refused() {
    let a = Adapter::new();
    let image = cha_image();
    for file in [
        b"not a definition".to_vec(),
        image[..image.len() / 2].to_vec(),
        // a corrupted image
        {
            let mut bad = image.clone();
            let at = bad.len() / 2;
            bad[at..at + 64].fill(0xa5);
            bad
        },
    ] {
        let r = a.upload(&file);
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let e: Value = r.json().unwrap();
        assert!(e["error"].is_string());
    }
    assert!(a.installed().is_empty());
    assert_eq!(a.free(), a.get_json("/api/definitions")["size"]);
}

#[test]
fn uploads_need_no_signature_and_downloads_need_a_server() {
    // docs/definitions.md: an uploaded file is accepted signed or not,
    // whoever signed it (the user chose the file); a download is checked
    // against the trusted keys (tests/updates.rs), and without an update
    // server there is none
    for file in [
        cha_image(),
        signed(&cha_image(), TRUSTED_KEY),
        signed(&cha_image(), OTHER_KEY),
    ] {
        let a = Adapter::new();
        assert_eq!(a.upload(&file).status(), StatusCode::OK);
        assert_eq!(a.installed(), ["wolf/cha"]);
    }
    let a = Adapter::new();
    let r = a
        .post("/api/definitions/download", &json!({"types": ["wolf/cha"]}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn uploading_the_same_file_again_changes_nothing() {
    let a = Adapter::new();
    let file = signed(&cha_image(), TRUSTED_KEY);
    assert_eq!(a.upload(&file).status(), StatusCode::OK);
    let free = a.free();
    let r = a.upload(&cha_image());
    assert_eq!(r.status(), StatusCode::OK);
    let reply: Value = r.json().unwrap();
    assert_eq!(reply["unchanged"], true);
    assert_eq!(a.free(), free);
}

#[test]
fn a_removed_definition_is_gone_at_once_and_its_space_free_after_a_restart() {
    let a = Adapter::new();
    let empty = a.free();
    assert_eq!(a.upload(&cha_image()).status(), StatusCode::OK);
    assert_eq!(a.bind(&heatpump()).status(), StatusCode::OK);
    let used = a.free();
    assert!(used < empty);

    let r = a
        .post("/api/definitions/remove", &json!({"type": "wolf/cha"}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(a.installed().is_empty());
    // the binding stays, the type is missing again, the record is on flash
    // until the restart
    assert_eq!(a.get_json("/api/devices"), heatpump());
    assert_eq!(
        a.get_json("/api/definitions")["missing"],
        json!(["wolf/cha"])
    );
    assert_eq!(a.free(), used);
    assert_eq!(a.get_json("/api/library")["types"], json!([]));
    std::thread::sleep(Duration::from_millis(300));
    let values = a.get_json("/api/values")["values"]
        .as_array()
        .unwrap()
        .clone();
    assert!(outside_temp(&values).is_none());
    // removing it again
    let r = a
        .post("/api/definitions/remove", &json!({"type": "wolf/cha"}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    a.reboot();
    assert!(a.installed().is_empty());
    assert_eq!(a.free(), empty);
    assert_eq!(a.get_json("/api/devices"), heatpump());
}

#[test]
fn definitions_and_devices_survive_a_restart() {
    let a = Adapter::new();
    assert_eq!(
        a.upload(&signed(&cha_image(), TRUSTED_KEY)).status(),
        StatusCode::OK
    );
    assert_eq!(a.bind(&heatpump()).status(), StatusCode::OK);
    let before = a.get_json("/api/definitions");
    a.reboot();
    let after = a.get_json("/api/definitions");
    assert_eq!(after["installed"], before["installed"]);
    assert_eq!(after["free"], before["free"]);
    assert_eq!(after["missing"], json!([]));
    assert_eq!(a.get_json("/api/devices"), heatpump());
    // the library is rebuilt from the partition: the values decode again
    let end = Instant::now() + Duration::from_secs(10);
    while outside_temp(
        &a.get_json("/api/values")["values"]
            .as_array()
            .unwrap()
            .clone(),
    )
    .is_none()
    {
        assert!(
            Instant::now() < end,
            "no outside temperature after the restart"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_bindings_survive_a_restart_without_their_definition() {
    let a = Adapter::with(None);
    let devices = json!([
        {"address": "08", "name": "heatpump", "type": "wolf/cha"},
        {"address": "15", "name": "controller"}
    ]);
    assert_eq!(a.bind(&devices).status(), StatusCode::OK);
    a.reboot();
    assert_eq!(a.get_json("/api/devices"), devices);
    // no bus: no values
    assert_eq!(a.get_json("/api/values")["count"], 0);
}

#[test]
fn a_new_version_of_a_definition_replaces_the_old_one() {
    let a = Adapter::new();
    let v1 = cha_image();
    assert_eq!(a.upload(&v1).status(), StatusCode::OK);
    let digest1 = a.get_json("/api/definitions")["installed"][0]["digest"].clone();
    // another version: the device file with another title
    let text = std::fs::read_to_string(testdata().join("wolf/cha.toml")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("wolf")).unwrap();
    std::fs::write(
        dir.path().join("wolf/cha.toml"),
        text.replace("title = \"Wolf CHA\"", "title = \"Wolf CHA v2\""),
    )
    .unwrap();
    for f in ["categories.toml", "all.toml"] {
        std::fs::copy(testdata().join(f), dir.path().join(f)).unwrap();
    }
    std::fs::create_dir_all(dir.path().join("standard")).unwrap();
    std::fs::copy(
        testdata().join("standard/ebus.toml"),
        dir.path().join("standard/ebus.toml"),
    )
    .unwrap();
    let defs = Definitions::load_with_types(dir.path().join("all.toml"), &["wolf/cha"]).unwrap();
    let v2 = image::write(defs.model(), Select::Type(0)).unwrap();
    assert_eq!(a.upload(&v2).status(), StatusCode::OK);
    let defs = a.get_json("/api/definitions");
    assert_eq!(defs["installed"].as_array().unwrap().len(), 1);
    assert_eq!(defs["installed"][0]["title"], "Wolf CHA v2");
    assert_ne!(defs["installed"][0]["digest"], digest1);
    // the old record is on flash until the restart
    assert!(a.free() < defs["size"].as_u64().unwrap() - 4096);
    a.reboot();
    let defs = a.get_json("/api/definitions");
    assert_eq!(defs["installed"][0]["title"], "Wolf CHA v2");
}
