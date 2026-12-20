//! The HTTP server's routes with an in-memory connection and a fake device.

extern crate std;

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};

use embassy_futures::block_on;
use embedded_io_async::{ErrorType, Read, Write};
use openebus_api::{Config, ConfigUpdate, ErrorCode};

use super::*;
use crate::config::DEFAULT;
use crate::ota::OtaError;
use crate::secureboot::SecureBootState;

/// A request in, the answer out.
#[derive(Default)]
struct Mem {
    input: Vec<u8>,
    pos: usize,
    output: Vec<u8>,
    keep_alive: Option<u64>,
    closed: bool,
}

impl ErrorType for Mem {
    type Error = Infallible;
}

impl Read for Mem {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
        let n = buf.len().min(self.input.len() - self.pos);
        buf[..n].copy_from_slice(&self.input[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Write for Mem {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        self.output.extend_from_slice(buf);
        Ok(buf.len())
    }
    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Connection for Mem {
    fn set_keep_alive(&mut self, secs: Option<u64>) {
        self.keep_alive = secs;
    }
    fn set_timeout(&mut self, _secs: Option<u64>) {}
    fn peer(&self) -> impl core::fmt::Debug {
        "test"
    }
    async fn readable(&mut self) {}
    fn is_open(&self) -> bool {
        true
    }

    async fn read_until(
        &mut self,
        buf: &mut [u8],
        _deadline_ms: u64,
    ) -> Option<Result<usize, Infallible>> {
        Some(self.read(buf).await)
    }

    async fn close(&mut self) {
        self.closed = true;
    }
}

struct FakeCaller {
    authorized: bool,
    session: Option<(session::Id, session::Info)>,
}

impl Caller for FakeCaller {
    fn authorized(&self) -> bool {
        self.authorized
    }
    fn session(&self) -> Option<(session::Id, session::Info)> {
        self.session
    }
    fn basic(&self) -> bool {
        false
    }
}

/// The button: pressed, or busy with something else.
struct Button {
    busy: bool,
    pressed: bool,
}

impl Confirm for Button {
    fn claim(&mut self) -> Result<(), OtaError> {
        if self.busy {
            Err(OtaError::ButtonBusy)
        } else {
            Ok(())
        }
    }
    async fn wait(self) -> Result<(), OtaError> {
        if self.pressed {
            Ok(())
        } else {
            Err(OtaError::NotConfirmed)
        }
    }
}

static INDEX: File = File {
    content_type: "text/html",
    gzip: false,
    data: b"<html>",
};
static ASSET: File = File {
    content_type: "text/javascript",
    gzip: true,
    data: b"js",
};

/// A device whose answers the tests set; records what was asked of it.
struct Fake {
    password: bool,
    authorized: bool,
    trial: Option<u64>,
    button_busy: bool,
    button_pressed: bool,
    devices_error: Option<SaveError<DevicesError>>,
    password_error: RefCell<Option<PasswordError>>,
    install: Result<InstallOutcome, String>,
    catalog_stale: bool,
    catalog_fetched: Cell<bool>,
    calls: RefCell<Vec<String>>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            password: false,
            authorized: true,
            trial: None,
            button_busy: false,
            button_pressed: true,
            devices_error: None,
            password_error: RefCell::new(None),
            install: Ok(InstallOutcome::Installed {
                name: "wolf/cha".into(),
                bytes: 4096,
            }),
            catalog_stale: false,
            catalog_fetched: Cell::new(false),
            calls: RefCell::new(Vec::new()),
        }
    }
}

impl Fake {
    fn call(&self, what: impl Into<String>) {
        self.calls.borrow_mut().push(what.into());
    }
    fn called(&self, what: &str) -> bool {
        self.calls.borrow().iter().any(|c| c == what)
    }
}

impl Platform<Mem> for Fake {
    type Caller = FakeCaller;
    type Confirm = Button;

    fn now_ms(&self) -> u64 {
        0
    }
    async fn caller(&self, _authorization: Option<&str>, cookie: Option<&str>) -> FakeCaller {
        let session = cookie.map(|_| {
            (
                [7; session::ID_LEN],
                session::Info {
                    via: session::Via::Password,
                    pending: false,
                    remaining_ms: 1000,
                },
            )
        });
        FakeCaller {
            authorized: self.authorized || !self.password,
            session,
        }
    }
    fn password_set(&self) -> bool {
        self.password
    }
    fn allow_plain(&self) -> bool {
        true
    }
    fn challenge_json(&self) -> Option<String> {
        self.password.then(|| r#"{"nonce":"n"}"#.into())
    }
    async fn check_proof(&self, _nonce: &str, proof: &str) -> bool {
        proof == "right"
    }
    async fn check_plain(&self, password: &str) -> bool {
        password == "right"
    }
    fn new_session(&self) -> session::Id {
        [1; session::ID_LEN]
    }
    fn start_button_login(&self) -> Result<session::Id, ButtonLoginError> {
        if self.button_busy {
            Err(ButtonLoginError::Busy { remaining_ms: 2500 })
        } else {
            Ok([2; session::ID_LEN])
        }
    }
    fn button_pending_ms(&self) -> Option<u64> {
        None
    }
    fn logout(&self, _id: &session::Id) {
        self.call("logout");
    }
    async fn set_password(
        &self,
        op: PasswordOp,
        _caller: &FakeCaller,
    ) -> Result<(), PasswordError> {
        self.call(match op {
            PasswordOp::Change { .. } => "change",
            PasswordOp::Key { .. } => "key",
            PasswordOp::Plain(_) => "plain",
            PasswordOp::Remove(_) => "remove",
        });
        self.password_error.borrow_mut().take().map_or(Ok(()), Err)
    }
    async fn set_allow_plain(&self, allow: bool) -> Result<(), PasswordError> {
        self.call(format!("allow_plain {allow}"));
        Ok(())
    }
    fn with_status<R>(&self, f: impl FnOnce(&StatusInfo<'_>) -> R) -> R {
        let secure_boot = SecureBootState::off();
        f(&crate::status::tests::base_info(&secure_boot))
    }
    fn ssid(&self) -> Option<String> {
        Some("home".into())
    }
    async fn write_log(&self, conn: &mut Mem) -> Result<(), Infallible> {
        conn.write_all(b"log line\n").await
    }
    fn file(&self, path: &str) -> Option<&'static File> {
        match path {
            "index.html" => Some(&INDEX),
            "assets/app.js" => Some(&ASSET),
            _ => None,
        }
    }
    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        let mut config = DEFAULT;
        if let Some(retries) = update.retries {
            config.retries = retries;
        }
        Ok(config)
    }
    async fn save_wifi(&self, ssid: &str, _password: &str) -> Result<(), &'static str> {
        if ssid.is_empty() {
            Err("no network name")
        } else {
            Ok(())
        }
    }
    async fn forget_wifi(&self) -> Result<(), &'static str> {
        Ok(())
    }
    async fn factory_reset(&self, keep_wifi: bool) -> Result<(), &'static str> {
        self.call(format!("reset {keep_wifi}"));
        Ok(())
    }
    fn trial_remaining(&self) -> Option<u64> {
        self.trial
    }
    async fn dismiss_rollback(&self) {}
    async fn restart(&self) -> ! {
        panic!("restart")
    }
    fn owner_keys(&self) -> Vec<(usize, OwnerKey)> {
        vec![(
            1,
            OwnerKey {
                id: [0xab; 32],
                name: "mine".into(),
            },
        )]
    }
    fn builtin_key_names(&self) -> &'static [&'static str] {
        &["release-1"]
    }
    fn check_owner_key(&self, _id: &[u8; 32], _name: &str) -> Result<(), OwnerKeyError> {
        Ok(())
    }
    async fn add_owner_key(&self, _id: [u8; 32], name: &str) -> Result<usize, String> {
        self.call(format!("add {name}"));
        Ok(2)
    }
    async fn remove_owner_key(&self, _slot: usize) -> Result<(), String> {
        Ok(())
    }
    fn confirm(&self, _what: &'static str) -> Button {
        Button {
            busy: self.button_busy,
            pressed: self.button_pressed,
        }
    }
    fn button_waiting_ms(&self) -> Option<u64> {
        Some(30_500)
    }
    fn updates(&self) -> UpdatesStatus {
        UpdatesStatus::default()
    }
    async fn set_updates(&self, _update: &SettingsUpdate) -> Result<UpdatesStatus, String> {
        Ok(UpdatesStatus::default())
    }
    async fn check_updates(&self) -> Result<UpdatesStatus, RequestError> {
        Err(RequestError::Busy)
    }
    fn install_update(&self) -> Result<(), RequestError> {
        Err(RequestError::Trial(42))
    }
    fn values_head_json(&self, language: &str) -> String {
        format!(r#"{{"lang":"{language}","values":["#)
    }
    fn value_json(&self, index: usize, _language: &str) -> Option<String> {
        (index < 3).then(|| index.to_string())
    }
    fn devices(&self) -> Vec<DeviceSetting> {
        Vec::new()
    }
    async fn set_devices(&self, _devices: &[DeviceSetting]) -> Result<(), SaveError<DevicesError>> {
        match &self.devices_error {
            None => Ok(()),
            Some(SaveError::Storage) => Err(SaveError::Storage),
            Some(SaveError::Invalid(e)) => Err(SaveError::Invalid(e.clone())),
        }
    }
    fn catalog_stale(&self) -> bool {
        self.catalog_stale
    }
    async fn fetch_catalog(&self) -> Result<(), RequestError> {
        self.catalog_fetched.set(true);
        Err(RequestError::NoServer)
    }
    fn library_json(&self) -> String {
        r#"{"types":[],"catalog":false}"#.into()
    }
    fn definitions_json(&self) -> String {
        "{}".into()
    }
    async fn install_definition(&self, file: &[u8]) -> Result<InstallOutcome, String> {
        self.call(format!("install {} bytes", file.len()));
        self.install.clone()
    }
    fn download_definitions(&self, types: Vec<String>) -> Result<(), RequestError> {
        self.call(format!("download {}", types.join(",")));
        Ok(())
    }
    fn remove_definition(&self, name: &str) -> Result<(), String> {
        Err(format!("{name} is not installed"))
    }
    fn mqtt(&self) -> MqttStatus {
        unimplemented!()
    }
    async fn set_mqtt(
        &self,
        _update: &MqttSettingsUpdate,
    ) -> Result<MqttStatus, SaveError<MqttSettingsError>> {
        Err(SaveError::Storage)
    }
    async fn firmware_upload(&self, conn: &mut Mem, params: Option<OtaParams>, initial: &[u8]) {
        self.call(format!(
            "upload {} initial, params {}",
            initial.len(),
            params.is_some()
        ));
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\n\r\nDONE:ok\n").await;
    }
    async fn websocket(
        &self,
        conn: &mut Mem,
        key: &str,
        _basic: bool,
        session: Option<session::Id>,
    ) {
        self.call(format!("ws {key} session {}", session.is_some()));
        let _ = conn
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .await;
    }
}

/// An answer: status line, headers, body.
struct Answer {
    status: String,
    head: String,
    body: String,
    closed: bool,
    keep_alive: Option<u64>,
    restarted: bool,
}

impl Answer {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }
}

fn run(fake: &Fake, request: &str) -> Answer {
    let mut conn = Mem {
        input: request.as_bytes().to_vec(),
        ..Mem::default()
    };
    // `restart` never returns: it panics in the fake
    let restarted = catch_unwind(AssertUnwindSafe(|| block_on(handle(&mut conn, fake)))).is_err();
    let text = String::from_utf8_lossy(&conn.output).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    Answer {
        status: head.lines().next().unwrap_or("").to_owned(),
        head: head.to_owned(),
        body: body.to_owned(),
        closed: conn.closed,
        keep_alive: conn.keep_alive,
        restarted,
    }
}

fn get(fake: &Fake, path: &str) -> Answer {
    run(fake, &format!("GET {path} HTTP/1.1\r\nHost: a\r\n\r\n"))
}

fn post(fake: &Fake, path: &str, body: &str) -> Answer {
    run(
        fake,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: a\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
}

#[test]
fn status_json_and_text() {
    let fake = Fake {
        password: true,
        ..Fake::default()
    };
    let a = get(&fake, "/api/status");
    assert_eq!(a.status, "HTTP/1.1 200 OK");
    let json = a.json();
    assert_eq!(json["password_set"], true);
    assert_eq!(json["wifi"]["ssid"], "home");
    let a = get(&fake, "/status");
    assert!(a.head.contains("text/plain"), "{}", a.head);
    assert!(!a.body.is_empty());
}

#[test]
fn changes_need_the_password() {
    let fake = Fake {
        password: true,
        authorized: false,
        ..Fake::default()
    };
    let a = post(&fake, "/api/config", r#"{"retries":5}"#);
    assert_eq!(a.status, "HTTP/1.1 401 Unauthorized");
    assert_eq!(a.json()["error"], "login required");
    // reading does not
    assert_eq!(get(&fake, "/api/updates").status, "HTTP/1.1 200 OK");
}

#[test]
fn config_and_bad_bodies() {
    let fake = Fake::default();
    let a = post(&fake, "/api/config", r#"{"retries":5}"#);
    assert_eq!(a.status, "HTTP/1.1 200 OK");
    assert_eq!(a.json()["retries"], 5);
    let a = post(&fake, "/api/config", "{nope");
    assert_eq!(a.status, "HTTP/1.1 400 Bad Request");
    assert!(
        a.json()["error"]
            .as_str()
            .unwrap()
            .starts_with("invalid JSON")
    );
    let big = format!(r#"{{"x":"{}"}}"#, "a".repeat(MAX_BODY));
    let a = post(&fake, "/api/config", &big);
    assert_eq!(a.json()["error"], "missing or too large body");
    // no body at all
    let a = run(&fake, "POST /api/config HTTP/1.1\r\n\r\n");
    assert_eq!(a.status, "HTTP/1.1 400 Bad Request");
}

#[test]
fn restarts_answer_close_and_restart() {
    let fake = Fake::default();
    let a = post(&fake, "/api/reboot", "{}");
    assert_eq!(a.json()["restart"], true);
    assert!(a.closed && a.restarted);
    let a = post(&fake, "/api/factory-reset", r#"{"keep_wifi":true}"#);
    assert!(a.restarted && fake.called("reset true"));
    let a = post(&fake, "/api/wifi", r#"{"ssid":""}"#);
    assert_eq!(a.json()["error"], "no network name");
    assert!(!a.restarted);
}

#[test]
fn trial_refuses_restarts_and_uploads() {
    let fake = Fake {
        trial: Some(90),
        ..Fake::default()
    };
    let a = post(&fake, "/api/reboot", "{}");
    assert_eq!(a.status, "HTTP/1.1 409 Conflict");
    assert!(a.json()["error"].as_str().unwrap().contains("90 s"));
    assert!(!a.restarted);
    // the upload tools read a plain line
    let a = post(&fake, "/update?size=4&crc=1", "abcd");
    assert!(
        a.body
            .starts_with("ERROR:the new firmware is still being checked"),
        "{}",
        a.body
    );
    assert!(!fake.called("upload 4 initial, params true"));
    // other changes go on
    assert_eq!(post(&fake, "/api/config", "{}").status, "HTTP/1.1 200 OK");
}

#[test]
fn login() {
    let fake = Fake {
        password: true,
        ..Fake::default()
    };
    let a = post(&fake, "/api/login", r#"{"password":"wrong"}"#);
    assert_eq!(a.status, "HTTP/1.1 401 Unauthorized");
    let a = post(&fake, "/api/login", r#"{"nonce":"n","proof":"right"}"#);
    assert_eq!(a.status, "HTTP/1.1 200 OK");
    assert!(a.head.contains("Set-Cookie: "), "{}", a.head);
    let a = post(&fake, "/api/login", r#"{"nonce":"n"}"#);
    assert_eq!(a.json()["error"], "need nonce and proof");
    assert_eq!(get(&fake, "/api/login/challenge").json()["nonce"], "n");
    let none = Fake::default();
    assert_eq!(
        post(&none, "/api/login", r#"{"password":"x"}"#).status,
        "HTTP/1.1 409 Conflict"
    );
    assert_eq!(
        get(&none, "/api/login/challenge").status,
        "HTTP/1.1 409 Conflict"
    );
    let busy = Fake {
        password: true,
        button_busy: true,
        ..Fake::default()
    };
    let a = post(&busy, "/api/login/button", "{}");
    assert_eq!(
        (a.status.as_str(), a.json()["wait_s"].as_u64()),
        ("HTTP/1.1 409 Conflict", Some(3))
    );
    let a = run(
        &fake,
        "POST /api/logout HTTP/1.1\r\nCookie: openebus_session=x\r\nContent-Length: 2\r\n\r\n{}",
    );
    assert!(fake.called("logout") && a.head.contains("Set-Cookie: "));
}

#[test]
fn password() {
    let fake = Fake::default();
    let a = post(
        &fake,
        "/api/password",
        r#"{"password":"x","key":{"iterations":1,"salt":"s","key":"k"}}"#,
    );
    assert_eq!(a.json()["error"], "one of change, key, password, remove");
    assert_eq!(
        post(&fake, "/api/password", "{}").json()["error"],
        "nothing to change"
    );
    assert_eq!(
        post(&fake, "/api/password", r#"{"password":null}"#).status,
        "HTTP/1.1 200 OK"
    );
    assert!(fake.called("remove"));
    post(&fake, "/api/password", r#"{"allow_plain":false}"#);
    assert!(fake.called("allow_plain false"));
    *fake.password_error.borrow_mut() =
        Some(PasswordError::Forbidden("the current password is wrong"));
    let a = post(&fake, "/api/password", r#"{"remove":{}}"#);
    assert_eq!(a.status, "HTTP/1.1 403 Forbidden");
    assert_eq!(a.json()["error"], "the current password is wrong");
}

#[test]
fn values_are_streamed() {
    let a = get(&Fake::default(), "/api/values?lang=de");
    assert!(!a.head.contains("Content-Length"), "{}", a.head);
    assert_eq!(a.body, r#"{"lang":"de","values":[0,1,2]}"#);
}

#[test]
fn files() {
    let fake = Fake::default();
    let a = get(&fake, "/");
    assert_eq!(a.body, "<html>");
    assert!(a.head.contains("no-cache"));
    // the interface routes itself
    assert_eq!(get(&fake, "/settings").body, "<html>");
    let a = get(&fake, "/assets/app.js");
    assert!(
        a.head.contains("immutable") && a.head.contains("Content-Encoding: gzip"),
        "{}",
        a.head
    );
    assert_eq!(get(&fake, "/missing.png").status, "HTTP/1.1 404 Not Found");
}

#[test]
fn devices() {
    let fake = Fake {
        devices_error: Some(SaveError::Invalid(DevicesError::TooMany)),
        ..Fake::default()
    };
    let a = post(&fake, "/api/devices", "[]");
    assert_eq!(a.status, "HTTP/1.1 400 Bad Request");
    let fake = Fake {
        devices_error: Some(SaveError::Storage),
        ..Fake::default()
    };
    assert_eq!(
        post(&fake, "/api/devices", "[]").json()["error"],
        "could not save the devices"
    );
    assert_eq!(post(&Fake::default(), "/api/devices", "[]").body, "[]");
}

#[test]
fn definitions() {
    let fake = Fake::default();
    let a = post(&fake, "/api/definitions", "OEDI....");
    assert_eq!(
        a.json(),
        serde_json::json!({ "ok": true, "name": "wolf/cha", "bytes": 4096 })
    );
    assert!(fake.called("install 8 bytes"));
    let unchanged = Fake {
        install: Ok(InstallOutcome::Unchanged {
            name: "wolf/cha".into(),
        }),
        ..Fake::default()
    };
    assert_eq!(
        post(&unchanged, "/api/definitions", "x").json()["unchanged"],
        true
    );
    let bad = Fake {
        install: Err("not a definition file".into()),
        ..Fake::default()
    };
    assert_eq!(
        post(&bad, "/api/definitions", "x").json()["error"],
        "not a definition file"
    );
    let a = post(
        &fake,
        "/api/definitions/download",
        r#"{"types":["wolf/cha","../x"]}"#,
    );
    assert_eq!(a.json()["error"], r#"invalid type name "../x""#);
    let a = post(
        &fake,
        "/api/definitions/download",
        r#"{"types":["wolf/cha"]}"#,
    );
    assert_eq!(a.status, "HTTP/1.1 202 Accepted");
    assert!(fake.called("download wolf/cha"));
    let a = post(&fake, "/api/definitions/remove", r#"{"type":"wolf/mm"}"#);
    assert_eq!(a.json()["error"], "wolf/mm is not installed");
}

#[test]
fn library_fetches_a_stale_catalog() {
    let fake = Fake {
        catalog_stale: true,
        ..Fake::default()
    };
    let a = get(&fake, "/api/library");
    assert!(fake.catalog_fetched.get());
    // a failed fetch still answers with what is installed
    assert_eq!(a.json()["catalog"], false);
    let fresh = Fake::default();
    get(&fresh, "/api/library");
    assert!(!fresh.catalog_fetched.get());
}

#[test]
fn updates() {
    let fake = Fake::default();
    let a = post(&fake, "/api/updates/check", "{}");
    assert_eq!(a.status, "HTTP/1.1 409 Conflict");
    let a = post(&fake, "/api/updates/install", "{}");
    assert!(a.json()["error"].as_str().unwrap().contains("42 s"));
}

#[test]
fn owner_keys() {
    let fake = Fake::default();
    let json = get(&fake, "/api/owner-keys").json();
    assert_eq!(json["builtin"], serde_json::json!(["release-1"]));
    assert_eq!(json["keys"][0]["name"], "mine");
    let add = format!(r#"{{"add":{{"id":"{}","name":"new"}}}}"#, "cd".repeat(32));
    let a = post(&fake, "/api/owner-keys", &add);
    assert_eq!(a.json()["slot"], 2);
    // the wait for the press keeps the connection alive
    assert_eq!(a.keep_alive, Some(10));
    assert!(fake.called("add new"));
    let busy = Fake {
        button_busy: true,
        ..Fake::default()
    };
    let a = post(&busy, "/api/owner-keys", &add);
    assert_eq!(
        (a.status.as_str(), a.json()["wait_s"].as_u64()),
        ("HTTP/1.1 409 Conflict", Some(31))
    );
    let unpressed = Fake {
        button_pressed: false,
        ..Fake::default()
    };
    assert_eq!(
        post(&unpressed, "/api/owner-keys", &add).status,
        "HTTP/1.1 403 Forbidden"
    );
    assert!(!unpressed.called("add new"));
    let a = post(
        &fake,
        "/api/owner-keys",
        r#"{"add":{"id":"zz","name":"x"}}"#,
    );
    assert_eq!(a.status, "HTTP/1.1 400 Bad Request");
}

#[test]
fn mqtt_errors() {
    let a = post(&Fake::default(), "/api/mqtt", r#"{"enabled":false}"#);
    assert_eq!(a.json()["error"], "could not save the settings");
}

#[test]
fn upload_websocket_log() {
    let fake = Fake::default();
    let a = post(&fake, "/update?size=4&crc=1", "abcd");
    assert_eq!(a.body, "DONE:ok\n");
    assert!(
        fake.called("upload 4 initial, params true"),
        "{:?}",
        fake.calls.borrow()
    );
    let a = run(
        &fake,
        "GET /ws HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: k\r\nCookie: openebus_session=x\r\n\r\n",
    );
    assert_eq!(a.status, "HTTP/1.1 101 Switching Protocols");
    assert!(
        fake.called("ws k session true"),
        "{:?}",
        fake.calls.borrow()
    );
    assert_eq!(get(&fake, "/ws").status, "HTTP/1.1 426 Upgrade Required");
    assert_eq!(get(&fake, "/api/log").body, "log line\n");
}

#[test]
fn bad_requests() {
    let fake = Fake::default();
    assert_eq!(get(&fake, "/api/nothing").status, "HTTP/1.1 404 Not Found");
    let huge = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD));
    assert_eq!(
        run(&fake, &huge).status,
        "HTTP/1.1 431 Request Header Fields Too Large"
    );
    // the connection ends before a whole head: no answer
    assert_eq!(run(&fake, "GET / HT").status, "");
}
