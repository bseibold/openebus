//! The simulated adapter over real HTTP (see docs/websocket-api.md).

use std::net::SocketAddr;
use std::time::Duration;

use openebus_api::auth::{self as proto, Scheme};
use openebus_sim::{Handle, Options, Sim};
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery";

struct Adapter {
    sim: Handle,
    client: Client,
}

impl Adapter {
    fn new() -> Self {
        Self::with(Options::default())
    }

    fn with(options: Options) -> Self {
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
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

    /// Reboots and waits until the adapter serves again.
    fn reboot(&self, auth: impl FnOnce(RequestBuilder) -> RequestBuilder) {
        let before = self.sim.restarts();
        let r = auth(self.post("/api/reboot", &json!({}))).send().unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(self.sim.wait_restarts(before + 1), "no reboot");
    }

    fn set_password(&self) {
        let r = self
            .post("/api/password", &json!({"password": PASSWORD}))
            .send()
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{:?}", r.text());
    }

    /// Logs in with challenge and proof; the session cookie (`name=value`).
    fn login(&self) -> String {
        let c: Value = self
            .get("/api/login/challenge")
            .send()
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(c["scheme"], "pbkdf2");
        let scheme = Scheme::from_name(c["scheme"].as_str().unwrap()).unwrap();
        let salt = proto::unhex(c["salt"].as_str().unwrap()).unwrap();
        let nonce = proto::unhex(c["nonce"].as_str().unwrap()).unwrap();
        let iterations = c["iterations"].as_u64().unwrap() as u32;
        let key = proto::derive(scheme, PASSWORD, &salt, iterations);
        let proof = proto::hex(&proto::login_proof(&key, &nonce));
        let r = self
            .post("/api/login", &json!({"nonce": c["nonce"], "proof": proof}))
            .send()
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        cookie(&r)
    }

    fn config(&self, lockout: u8, auth: impl FnOnce(RequestBuilder) -> RequestBuilder) -> Response {
        auth(self.post("/api/config", &json!({"lockout": lockout})))
            .send()
            .unwrap()
    }

    fn status(&self) -> Value {
        self.get("/api/status").send().unwrap().json().unwrap()
    }
}

fn cookie(r: &Response) -> String {
    let set = r.headers()["set-cookie"].to_str().unwrap();
    set.split(';').next().unwrap().to_string()
}

fn with_cookie(c: &str) -> impl FnOnce(RequestBuilder) -> RequestBuilder {
    let c = c.to_string();
    move |r| r.header("Cookie", c)
}

fn basic(password: &'static str) -> impl FnOnce(RequestBuilder) -> RequestBuilder {
    move |r| r.basic_auth("", Some(password))
}

fn none(r: RequestBuilder) -> RequestBuilder {
    r
}

#[test]
fn status_is_served() {
    let a = Adapter::new();
    let r = a.get("/api/status").send().unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v: Value = r.json().unwrap();
    assert_eq!(v["password_set"], false);
    let text = a.get("/status").send().unwrap().text().unwrap();
    assert!(text.contains("sim"), "{text}");
}

#[test]
fn config_without_password() {
    let a = Adapter::new();
    let r = a.config(9, none);
    assert_eq!(r.status(), StatusCode::OK);
    let v: Value = r.json().unwrap();
    assert_eq!(v["lockout"], 9);
}

#[test]
fn password_protects_changes() {
    let a = Adapter::new();
    a.set_password();
    assert_eq!(a.status()["password_set"], true);
    assert_eq!(a.config(4, none).status(), StatusCode::UNAUTHORIZED);
    // reading stays open
    assert_eq!(
        a.get("/api/owner-keys").send().unwrap().status(),
        StatusCode::OK
    );
}

#[test]
fn basic_auth() {
    let a = Adapter::new();
    a.set_password();
    assert_eq!(a.config(4, basic(PASSWORD)).status(), StatusCode::OK);
    assert_eq!(
        a.config(5, basic("wrong password")).status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(a.status()["config"]["lockout"], 4);
}

#[test]
fn challenge_proof_login_gives_a_session() {
    let a = Adapter::new();
    // no password: nothing to log in to
    assert_eq!(
        a.get("/api/login/challenge").send().unwrap().status(),
        StatusCode::CONFLICT
    );
    a.set_password();
    // a wrong proof is refused
    let c: Value = a
        .get("/api/login/challenge")
        .send()
        .unwrap()
        .json()
        .unwrap();
    let r = a
        .post(
            "/api/login",
            &json!({"nonce": c["nonce"], "proof": "00".repeat(32)}),
        )
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    let session = a.login();
    assert_eq!(a.config(6, with_cookie(&session)).status(), StatusCode::OK);
    assert_eq!(a.status()["config"]["lockout"], 6);

    // after the logout the cookie is worth nothing
    let r = a
        .post("/api/logout", &json!({}))
        .header("Cookie", &session)
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(
        a.config(7, with_cookie(&session)).status(),
        StatusCode::UNAUTHORIZED
    );
}

#[test]
fn reboot_ends_sessions_and_keeps_the_rest() {
    let a = Adapter::new();
    a.set_password();
    let session = a.login();
    assert_eq!(a.config(8, with_cookie(&session)).status(), StatusCode::OK);

    a.reboot(with_cookie(&session));
    assert_eq!(a.sim.restarts(), 1);

    assert_eq!(
        a.config(3, with_cookie(&session)).status(),
        StatusCode::UNAUTHORIZED
    );
    let status = a.status();
    assert_eq!(status["password_set"], true);
    assert_eq!(status["config"]["lockout"], 8);
    // the password still works, a new session too
    let fresh = a.login();
    assert_eq!(a.config(2, with_cookie(&fresh)).status(), StatusCode::OK);
    assert_ne!(fresh, session);
}

#[test]
fn refusing_plain_passwords_survives_a_reboot() {
    let a = Adapter::new();
    a.set_password();
    let r = a
        .post("/api/password", &json!({"allow_plain": false}))
        .basic_auth("", Some(PASSWORD))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(a.status()["allow_plain"], false);
    assert_eq!(
        a.config(4, basic(PASSWORD)).status(),
        StatusCode::UNAUTHORIZED
    );

    let session = a.login();
    a.reboot(with_cookie(&session));

    assert_eq!(a.status()["allow_plain"], false);
    assert_eq!(
        a.config(4, basic(PASSWORD)).status(),
        StatusCode::UNAUTHORIZED
    );
    // the proof login is not affected
    let session = a.login();
    assert_eq!(a.config(4, with_cookie(&session)).status(), StatusCode::OK);
}

#[test]
fn a_session_cannot_remove_the_password() {
    let a = Adapter::new();
    a.set_password();
    let session = a.login();
    let r = a
        .post("/api/password", &json!({"password": null}))
        .header("Cookie", &session)
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(a.status()["password_set"], true);

    let r = a
        .post("/api/password", &json!({"password": null}))
        .basic_auth("", Some(PASSWORD))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK, "{:?}", r.text());
    assert_eq!(a.status()["password_set"], false);
}

const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn keys(a: &Adapter) -> Vec<Value> {
    let v: Value = a.get("/api/owner-keys").send().unwrap().json().unwrap();
    v["keys"].as_array().unwrap().clone()
}

fn add_key_request(a: &Adapter) -> RequestBuilder {
    a.post(
        "/api/owner-keys",
        &json!({"add": {"id": KEY, "name": "laptop"}}),
    )
}

fn check_owner_keys(a: &Adapter, add: impl FnOnce()) {
    assert!(keys(a).is_empty());
    add();
    let list = keys(a);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], KEY);
    assert_eq!(list[0]["name"], "laptop");

    a.reboot(none);
    assert_eq!(keys(a), list, "kept across the reboot");

    let r = a
        .post("/api/owner-keys", &json!({"remove": list[0]["slot"]}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(keys(a).is_empty());
    a.reboot(none);
    assert!(keys(a).is_empty(), "removal kept across the reboot");
}

#[test]
fn owner_keys_with_the_button_pressed_by_the_test() {
    let a = Adapter::new();
    check_owner_keys(&a, || {
        let request = add_key_request(&a);
        let adding = std::thread::spawn(move || request.send().unwrap().status());
        // a press before the request waits for it does nothing: repeat
        while !adding.is_finished() {
            a.sim.press_button();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(adding.join().unwrap(), StatusCode::OK);
    });
}

#[test]
fn owner_keys_with_the_automatic_button() {
    let a = Adapter::with(Options {
        auto_button: true,
        ..Options::default()
    });
    check_owner_keys(&a, || {
        assert_eq!(add_key_request(&a).send().unwrap().status(), StatusCode::OK);
    });
}

#[test]
fn owner_keys_need_the_password() {
    let a = Adapter::with(Options {
        auto_button: true,
        ..Options::default()
    });
    a.set_password();
    assert_eq!(
        add_key_request(&a).send().unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(keys(&a).is_empty());
    assert_eq!(
        add_key_request(&a)
            .basic_auth("", Some(PASSWORD))
            .send()
            .unwrap()
            .status(),
        StatusCode::OK
    );
}

#[test]
fn button_login_with_the_automatic_button() {
    let a = Adapter::with(Options {
        auto_button: true,
        ..Options::default()
    });
    a.set_password();
    let r = a.post("/api/login/button", &json!({})).send().unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let session = cookie(&r);
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let r = a.config(5, with_cookie(&session));
        if r.status() == StatusCode::OK {
            break;
        }
        assert!(std::time::Instant::now() < end, "never confirmed");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn unknown_route_is_404() {
    let a = Adapter::new();
    assert_eq!(
        a.get("/api/nothing").send().unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        a.get("/nothing.js").send().unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[test]
fn stubs_answer_honestly() {
    let a = Adapter::new();
    for path in [
        "/api/devices",
        "/api/definitions",
        "/api/updates",
        "/api/mqtt",
        "/api/values",
        "/api/library",
    ] {
        let r = a.get(path).send().unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        let _: Value = r.json().unwrap();
    }
    let r = a
        .post("/api/definitions/remove", &json!({"type": "wolf/cha"}))
        .send()
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn web_interface_from_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    std::fs::write(dir.path().join("index.html"), "<h1>sim</h1>").unwrap();
    std::fs::write(dir.path().join("assets/app.js"), "let a = 1;").unwrap();
    std::fs::write(dir.path().join("assets/big.css.gz"), [0x1f, 0x8b, 1, 2, 3]).unwrap();
    let a = Adapter::with(Options {
        ui: Some(dir.path().to_path_buf()),
        ..Options::default()
    });

    let r = a.get("/").send().unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(r.text().unwrap(), "<h1>sim</h1>");

    let r = a.get("/assets/app.js").send().unwrap();
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );
    assert!(r.headers().get("content-encoding").is_none());
    assert_eq!(r.text().unwrap(), "let a = 1;");

    let r = a.get("/assets/big.css").send().unwrap();
    assert_eq!(r.headers()["content-encoding"], "gzip");
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/css")
    );

    // a route of the interface gets the index page, a missing file a 404
    assert_eq!(
        a.get("/settings").send().unwrap().text().unwrap(),
        "<h1>sim</h1>"
    );
    assert_eq!(
        a.get("/assets/missing.js").send().unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[test]
fn a_missing_ui_directory_is_an_error() {
    let options = Options {
        ui: Some("/nonexistent/openebus-ui".into()),
        ..Options::default()
    };
    assert!(Sim::start_with("127.0.0.1:0".parse().unwrap(), options).is_err());
}
