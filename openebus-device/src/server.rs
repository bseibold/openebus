//! The device's HTTP server, independent of the hardware: reads one request
//! from a [`Connection`], routes it ([`crate::http`]), checks the password
//! and answers, with everything device-specific behind a [`Platform`].
//!
//! The firmware implements [`Platform`] (NVS, flash, WiFi, the button, the
//! update task) and [`Connection`] (its TCP socket) and only accepts
//! connections; the host tests drive every route with a fake of each.
//!
//! Routes (see `docs/websocket-api.md` for the bodies):
//!
//! - `GET /`, `GET /assets/..`  web interface (embedded, gzipped)
//! - `GET /status`              status as text (for curl)
//! - `GET /api/status`          status as JSON
//! - `GET /api/log`             buffered log (survives restarts) as text
//! - `GET /api/login/challenge`, `POST /api/login`, `POST /api/login/button`,
//!   `POST /api/logout`         login (session cookie)
//! - `POST /api/config`         eBUS settings (JSON as in the WebSocket API)
//! - `POST /api/wifi`           `{"ssid", "password"}`, then restart
//! - `POST /api/wifi/forget`    restart into the setup access point
//! - `POST /api/factory-reset`  `{}` or `{"keep_wifi": true}`: delete all
//!   settings (but the network), restart
//! - `POST /api/password`       set, change or remove the password
//! - `POST /api/reboot`
//! - `POST /api/rollback/dismiss`  hide the last rollback in the status
//! - `GET /api/owner-keys`, `POST /api/owner-keys`  the owner's signing keys
//! - `GET /api/updates`, `POST /api/updates`  settings of the automatic updates
//! - `POST /api/updates/check`, `POST /api/updates/install`
//! - `GET /api/values`, `GET /api/library`, `GET|POST /api/devices`
//! - `GET|POST /api/definitions`, `POST /api/definitions/download`,
//!   `POST /api/definitions/remove`
//! - `GET|POST /api/mqtt`
//! - `POST /update?size=<bytes>&crc=<zlib crc32>[&signature=skip]`  firmware upload (OTA)
//! - `GET /ws`                  WebSocket API (see `openebus-api`)
//!
//! Changes need the password (session cookie or HTTP Basic) once one is set.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use embedded_io_async::{Read, Write};
use openebus_api::{Config, ConfigUpdate, ErrorCode};

use crate::defs::InstallOutcome;
use crate::http::{self, MAX_HEAD, Request, Route, response_head, response_head_with};
use crate::mqtt::{MqttSettingsError, MqttSettingsUpdate, MqttStatus};
use crate::ota::{Confirm, OtaParams};
use crate::ownerkeys::{OwnerKey, OwnerKeyError};
use crate::session;
use crate::status::{StatusExtra, StatusInfo, status_json, status_text};
use crate::updates::{SettingsUpdate, UpdatesStatus};
use crate::values::{DeviceSetting, DevicesError};

/// Largest accepted JSON request body.
pub const MAX_BODY: usize = 512;
/// Longest body of the requests that carry lists or certificates
/// (`/api/devices`, `/api/mqtt` with a CA certificate in PEM).
pub const MAX_LARGE_BODY: usize = 8192;
/// Largest definition file (`POST /api/definitions`).
pub const MAX_DEFINITION_BODY: usize = 128 * 1024;
/// Seconds a new connection has to send its request head; the body
/// (uploads) has the connection's own read timeout.
pub const HEAD_TIMEOUT_SECS: u64 = 5;

const JSON: &str = "application/json";

/// One accepted connection.
#[allow(async_fn_in_trait)]
pub trait Connection: Read + Write {
    /// TCP keep-alive probes every `secs` (`None`: off): keeps a peer that
    /// waits for an answer (the button) from looking idle.
    fn set_keep_alive(&mut self, secs: Option<u64>);
    /// Reads and writes give up after `secs` without progress (`None`: never).
    fn set_timeout(&mut self, secs: Option<u64>);
    /// The peer's address, for the log.
    fn peer(&self) -> impl core::fmt::Debug;
    /// Completes when data (or the end of the stream) can be read, without
    /// consuming it.
    async fn readable(&mut self);
    /// The peer has not closed the connection (as far as known without
    /// reading).
    fn is_open(&self) -> bool;
    /// Reads like [`Read::read`], but gives up at `deadline_ms` (the
    /// platform's clock); `None` then.
    async fn read_until(
        &mut self,
        buf: &mut [u8],
        deadline_ms: u64,
    ) -> Option<Result<usize, Self::Error>>;
    /// Sends what is pending and the end of the stream, and waits (briefly)
    /// until the peer has it: before a restart, so the client sees the end.
    async fn close(&mut self);
}

/// Who sent a request.
pub trait Caller {
    /// May change settings: an active session, the right password by HTTP
    /// Basic, or no password set.
    fn authorized(&self) -> bool;
    /// The request's session (cookie) and its state, if any.
    fn session(&self) -> Option<(session::Id, session::Info)>;
    /// The right password by HTTP Basic (lasts for the connection).
    fn basic(&self) -> bool;
    /// The session, if active (not a pending button login).
    fn active_session(&self) -> Option<session::Id> {
        self.session().filter(|(_, s)| !s.pending).map(|(id, _)| id)
    }
}

/// A password operation (`POST /api/password`, the console).
pub enum PasswordOp {
    /// Sealed with the current key: proves the current password.
    Change {
        nonce: String,
        iterations: u32,
        salt: String,
        key: String,
        mac: String,
    },
    /// A new key, unprotected.
    Key {
        iterations: u32,
        salt: String,
        key: String,
    },
    /// A new password in plain text (the adapter derives the key).
    Plain(String),
    /// Remove the password: with a login proof (nonce, proof), or without.
    Remove(Option<(String, String)>),
}

/// Why the password (or a password setting) was not changed.
#[derive(Debug)]
pub enum PasswordError {
    /// Not allowed for this caller (`403`).
    Forbidden(&'static str),
    /// Invalid input (`400`).
    Invalid(String),
    /// Storage unavailable or the write failed.
    Storage,
}

impl core::fmt::Display for PasswordError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Forbidden(why) => write!(f, "{why}"),
            Self::Invalid(why) => write!(f, "{why}"),
            Self::Storage => write!(f, "could not be saved"),
        }
    }
}

impl From<crate::auth::PasswordError> for PasswordError {
    fn from(e: crate::auth::PasswordError) -> Self {
        Self::Invalid(alloc::string::ToString::to_string(&e))
    }
}

/// Why a button login cannot start.
#[derive(Debug, PartialEq, Eq)]
pub enum ButtonLoginError {
    /// Without a password there is nothing to log in to.
    NoPassword,
    /// The board has no button.
    NoButton,
    /// The button waits for something else for this long.
    Busy { remaining_ms: u64 },
}

/// Why new settings (devices, MQTT) were not taken.
#[derive(Debug, PartialEq, Eq)]
pub enum SaveError<E> {
    Invalid(E),
    Storage,
}

/// Why an update check, install or download cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    /// A check or download is already running.
    Busy,
    /// No server configured.
    NoServer,
    /// The task did not answer in time.
    Timeout,
    /// A new firmware is on trial (seconds it runs at most still).
    Trial(u64),
}

impl RequestError {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Busy | Self::Trial(_) => "409 Conflict",
            Self::NoServer => "400 Bad Request",
            Self::Timeout => "504 Gateway Timeout",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Busy => "an update check or download is already running".into(),
            Self::NoServer => crate::updates::SettingsError::NoServer.message().into(),
            Self::Timeout => "the check takes too long, see the status".into(),
            Self::Trial(secs) => trial_refusal(*secs),
        }
    }
}

/// Why a request that would restart or replace the firmware is refused
/// while a new firmware is on trial.
pub fn trial_refusal(secs: u64) -> String {
    alloc::format!(
        "the new firmware is still being checked (at most {secs} s more), try again afterwards"
    )
}

/// One file of the web interface.
pub struct File {
    pub content_type: &'static str,
    /// `data` is gzip-compressed (sent with `Content-Encoding: gzip`).
    pub gzip: bool,
    pub data: &'static [u8],
}

/// What the server needs from the device. `C` is its connection type.
#[allow(async_fn_in_trait)]
pub trait Platform<C: Connection> {
    type Caller: Caller;
    /// The button, to confirm adding an owner key.
    type Confirm: Confirm;

    /// Milliseconds since boot.
    fn now_ms(&self) -> u64;
    /// A request arrived (the network LED).
    fn activity(&self) {}

    // --- login ---
    /// The caller of a request with these headers.
    async fn caller(&self, authorization: Option<&str>, cookie: Option<&str>) -> Self::Caller;
    fn password_set(&self) -> bool;
    /// Plain passwords are accepted (HTTP Basic, plain login).
    fn allow_plain(&self) -> bool;
    /// A login challenge as JSON; `None` without a password.
    fn challenge_json(&self) -> Option<String>;
    async fn check_proof(&self, nonce: &str, proof: &str) -> bool;
    async fn check_plain(&self, password: &str) -> bool;
    /// Starts a session after a successful login.
    fn new_session(&self) -> session::Id;
    /// Starts a button login: a pending session.
    fn start_button_login(&self) -> Result<session::Id, ButtonLoginError>;
    /// Milliseconds a button login (of any client) still waits.
    fn button_pending_ms(&self) -> Option<u64>;
    fn logout(&self, id: &session::Id);
    async fn set_password(
        &self,
        op: PasswordOp,
        caller: &Self::Caller,
    ) -> Result<(), PasswordError>;
    async fn set_allow_plain(&self, allow: bool) -> Result<(), PasswordError>;

    // --- status ---
    /// Calls `f` with the status.
    fn with_status<R>(&self, f: impl FnOnce(&StatusInfo<'_>) -> R) -> R;
    /// The saved WiFi network.
    fn ssid(&self) -> Option<String>;
    /// Writes the buffered log.
    async fn write_log(&self, conn: &mut C) -> Result<(), C::Error>;
    /// A file of the web interface (`index.html`, `assets/..`).
    fn file(&self, path: &str) -> Option<&'static File>;

    // --- settings ---
    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode>;
    async fn save_wifi(&self, ssid: &str, password: &str) -> Result<(), &'static str>;
    async fn forget_wifi(&self) -> Result<(), &'static str>;
    async fn factory_reset(&self, keep_wifi: bool) -> Result<(), &'static str>;
    /// Seconds a new firmware still runs on trial (requests that restart
    /// the adapter or replace the previous firmware wait for its end).
    fn trial_remaining(&self) -> Option<u64>;
    async fn dismiss_rollback(&self);
    /// Restarts the adapter (the answer is sent and the connection closed).
    async fn restart(&self) -> !;

    // --- owner keys ---
    fn owner_keys(&self) -> Vec<(usize, OwnerKey)>;
    /// Names of the keys built into the firmware.
    fn builtin_key_names(&self) -> &'static [&'static str];
    /// Whether this key could be added (before asking for the button).
    fn check_owner_key(&self, id: &[u8; 32], name: &str) -> Result<(), OwnerKeyError>;
    async fn add_owner_key(&self, id: [u8; 32], name: &str) -> Result<usize, String>;
    async fn remove_owner_key(&self, slot: usize) -> Result<(), String>;
    /// The button, for `what`.
    fn confirm(&self, what: &'static str) -> Self::Confirm;
    /// Milliseconds the button still waits for something else.
    fn button_waiting_ms(&self) -> Option<u64>;

    // --- automatic updates ---
    fn updates(&self) -> UpdatesStatus;
    async fn set_updates(&self, update: &SettingsUpdate) -> Result<UpdatesStatus, String>;
    async fn check_updates(&self) -> Result<UpdatesStatus, RequestError>;
    fn install_update(&self) -> Result<(), RequestError>;

    // --- values and device definitions ---
    /// `GET /api/values` before the values: `{"categories":..,"values":[`.
    fn values_head_json(&self, language: &str) -> String;
    /// Value `index` as JSON; `None` past the last.
    fn value_json(&self, index: usize, language: &str) -> Option<String>;
    fn devices(&self) -> Vec<DeviceSetting>;
    async fn set_devices(&self, devices: &[DeviceSetting]) -> Result<(), SaveError<DevicesError>>;
    /// The server's list of device types is old or missing.
    fn catalog_stale(&self) -> bool;
    /// Fetches the server's list of device types (waits for it).
    async fn fetch_catalog(&self) -> Result<(), RequestError>;
    fn library_json(&self) -> String;
    fn definitions_json(&self) -> String;
    /// Installs an uploaded definition file (signed or not).
    async fn install_definition(&self, file: &[u8]) -> Result<InstallOutcome, String>;
    /// Starts downloading these types from the update server.
    fn download_definitions(&self, types: Vec<String>) -> Result<(), RequestError>;
    fn remove_definition(&self, name: &str) -> Result<(), String>;

    // --- MQTT ---
    fn mqtt(&self) -> MqttStatus;
    async fn set_mqtt(
        &self,
        update: &MqttSettingsUpdate,
    ) -> Result<MqttStatus, SaveError<MqttSettingsError>>;

    // --- connections that stay ---
    /// `POST /update`: receives and installs the firmware (answers itself).
    async fn firmware_upload(&self, conn: &mut C, params: Option<OtaParams>, initial: &[u8]);
    /// `GET /ws`: completes the upgrade and serves the WebSocket (answers
    /// itself, also when there is no room for another client).
    async fn websocket(&self, conn: &mut C, key: &str, basic: bool, session: Option<session::Id>);
    /// `POST /api/test/hang` (watchdog test builds only): `false` where
    /// there is no such hook.
    async fn test_hang(&self, _conn: &mut C) -> bool {
        false
    }
}

/// Serves one request on `conn`.
pub async fn handle<C: Connection, P: Platform<C>>(conn: &mut C, platform: &P) {
    platform.activity();
    let mut buf = vec![0u8; MAX_HEAD];
    let mut len = 0;
    // idle or half-sent requests must not hold a worker for long
    let deadline = platform.now_ms() + HEAD_TIMEOUT_SECS * 1000;
    let request = loop {
        if len == buf.len() {
            let _ = respond(
                conn,
                "431 Request Header Fields Too Large",
                "text/plain",
                b"",
            )
            .await;
            return;
        }
        match conn.read_until(&mut buf[len..], deadline).await {
            None | Some(Ok(0) | Err(_)) => return,
            Some(Ok(n)) => len += n,
        }
        if let Some(request) = http::parse(&buf[..len]) {
            break request;
        }
    };

    let caller = platform.caller(request.authorization, request.cookie).await;

    if request.method == "POST" && request.path == "/api/test/hang" {
        if !caller.authorized() {
            let _ = respond(
                conn,
                "401 Unauthorized",
                JSON,
                br#"{"error":"login required"}"#,
            )
            .await;
            return;
        }
        if platform.test_hang(conn).await {
            return;
        }
    }

    let route = http::route(&request);
    if route.needs_password() && !caller.authorized() {
        let _ = respond(
            conn,
            "401 Unauthorized",
            JSON,
            br#"{"error":"login required"}"#,
        )
        .await;
        return;
    }
    if matches!(
        route,
        Route::Wifi | Route::WifiForget | Route::FactoryReset | Route::Reboot | Route::Update
    ) && let Some(secs) = platform.trial_remaining()
    {
        let message = trial_refusal(secs);
        log::warn!("refused during the firmware trial: {message}");
        if matches!(route, Route::Update) {
            // the upload tools read a plain `ERROR:` line
            let body = alloc::format!("ERROR:{message}\n");
            let _ = respond(conn, "409 Conflict", "text/plain", body.as_bytes()).await;
        } else {
            error(conn, "409 Conflict", &message).await;
        }
        return;
    }

    match route {
        Route::File(path) => file(conn, platform, path).await,
        Route::StatusText => {
            let text = platform.with_status(status_text);
            let _ = respond(conn, "200 OK", "text/plain; charset=utf-8", text.as_bytes()).await;
        }
        Route::Status => {
            let ssid = platform.ssid();
            let extra = StatusExtra {
                ssid: ssid.as_deref(),
                password_set: platform.password_set(),
                authorized: caller.authorized(),
                session: caller.session().map(|(_, info)| info),
                allow_plain: platform.allow_plain(),
                button_pending_s: platform.button_pending_ms().map(|ms| ms.div_ceil(1000)),
            };
            let json = platform.with_status(|info| status_json(info, &extra));
            let _ = respond_json(conn, "200 OK", &json).await;
        }
        Route::Log => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
            if conn.write_all(head.as_bytes()).await.is_ok() {
                let _ = platform.write_log(conn).await;
            }
        }
        Route::LoginChallenge => match platform.challenge_json() {
            Some(json) => {
                let _ = respond_json(conn, "200 OK", &json).await;
            }
            None => error(conn, "409 Conflict", "no password set").await,
        },
        Route::Login => {
            #[derive(serde::Deserialize)]
            struct Body {
                nonce: Option<String>,
                proof: Option<String>,
                password: Option<String>,
            }
            let Some(body) = json_body::<C, Body>(conn, &request, MAX_BODY).await else {
                return;
            };
            if !platform.password_set() {
                return error(conn, "409 Conflict", "no password set").await;
            }
            let ok = match (body.nonce, body.proof, body.password) {
                (Some(nonce), Some(proof), None) => platform.check_proof(&nonce, &proof).await,
                (None, None, Some(password)) => platform.check_plain(&password).await,
                _ => return error(conn, "400 Bad Request", "need nonce and proof").await,
            };
            if ok {
                let id = platform.new_session();
                let _ = respond_with_cookie(conn, "200 OK", r#"{"ok":true}"#, Some(&id)).await;
            } else {
                let _ = respond(
                    conn,
                    "401 Unauthorized",
                    JSON,
                    br#"{"error":"wrong password"}"#,
                )
                .await;
            }
        }
        Route::ButtonLogin => match platform.start_button_login() {
            Ok(id) => {
                let json = alloc::format!(
                    r#"{{"ok":true,"pending_s":{}}}"#,
                    session::PENDING_MS / 1000
                );
                let _ = respond_with_cookie(conn, "200 OK", &json, Some(&id)).await;
            }
            Err(ButtonLoginError::NoPassword) => {
                error(conn, "409 Conflict", "no password set").await
            }
            Err(ButtonLoginError::NoButton) => {
                error(
                    conn,
                    "409 Conflict",
                    "this adapter has no button the firmware reads: use the serial console",
                )
                .await
            }
            Err(ButtonLoginError::Busy { remaining_ms }) => {
                let json = alloc::format!(
                    r#"{{"error":"the button is waiting to confirm something else","wait_s":{}}}"#,
                    remaining_ms.div_ceil(1000)
                );
                let _ = respond_json(conn, "409 Conflict", &json).await;
            }
        },
        Route::Logout => {
            if let Some((id, _)) = caller.session() {
                platform.logout(&id);
            }
            let _ = respond_with_cookie(conn, "200 OK", r#"{"ok":true}"#, None).await;
        }
        Route::Config => {
            let Some(update) = json_body::<C, ConfigUpdate>(conn, &request, MAX_BODY).await else {
                return;
            };
            match platform.set_config(&update).await {
                Ok(new) => respond_serialized(conn, "200 OK", &new).await,
                Err(e) => error(conn, "400 Bad Request", &alloc::format!("{e}")).await,
            }
        }
        Route::Wifi => {
            #[derive(serde::Deserialize)]
            struct Body {
                ssid: String,
                #[serde(default)]
                password: String,
            }
            let Some(body) = json_body::<C, Body>(conn, &request, MAX_BODY).await else {
                return;
            };
            match platform.save_wifi(&body.ssid, &body.password).await {
                Ok(()) => restart(conn, platform).await,
                Err(e) => error(conn, "400 Bad Request", e).await,
            }
        }
        Route::WifiForget => match platform.forget_wifi().await {
            Ok(()) => restart(conn, platform).await,
            Err(e) => error(conn, "500 Internal Server Error", e).await,
        },
        Route::FactoryReset => {
            #[derive(serde::Deserialize)]
            struct Body {
                #[serde(default)]
                keep_wifi: bool,
            }
            let Some(body) = json_body::<C, Body>(conn, &request, MAX_BODY).await else {
                return;
            };
            match platform.factory_reset(body.keep_wifi).await {
                Ok(()) => restart(conn, platform).await,
                Err(e) => error(conn, "500 Internal Server Error", e).await,
            }
        }
        Route::RollbackDismiss => {
            platform.dismiss_rollback().await;
            let _ = respond_json(conn, "200 OK", r#"{"ok":true}"#).await;
        }
        Route::OwnerKeys => {
            let keys: Vec<serde_json::Value> = platform
                .owner_keys()
                .iter()
                .map(|(slot, k)| {
                    serde_json::json!({
                        "slot": slot,
                        "id": openebus_api::auth::hex(&k.id),
                        "name": k.name,
                    })
                })
                .collect();
            let json = serde_json::json!({
                "slots": crate::ownerkeys::SLOTS,
                "builtin": platform.builtin_key_names(),
                "keys": keys,
            });
            respond_serialized(conn, "200 OK", &json).await;
        }
        Route::OwnerKeysSet => {
            #[derive(serde::Deserialize)]
            struct Add {
                id: String,
                name: String,
            }
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "lowercase")]
            enum Body {
                Add(Add),
                Remove(usize),
            }
            let Some(body) = json_body::<C, Body>(conn, &request, MAX_BODY).await else {
                return;
            };
            match body {
                Body::Remove(slot) => match platform.remove_owner_key(slot).await {
                    Ok(()) => {
                        let _ = respond_json(conn, "200 OK", r#"{"ok":true}"#).await;
                    }
                    Err(e) => error(conn, "400 Bad Request", &e).await,
                },
                Body::Add(add) => add_owner_key(conn, platform, &add.id, &add.name).await,
            }
        }
        Route::Password => password(conn, platform, &request, &caller).await,
        Route::Reboot => restart(conn, platform).await,
        Route::Updates => respond_serialized(conn, "200 OK", &platform.updates()).await,
        Route::UpdatesSet => {
            let Some(update) = json_body::<C, SettingsUpdate>(conn, &request, MAX_BODY).await
            else {
                return;
            };
            match platform.set_updates(&update).await {
                Ok(status) => respond_serialized(conn, "200 OK", &status).await,
                Err(e) => error(conn, "400 Bad Request", &e).await,
            }
        }
        Route::UpdatesCheck => match platform.check_updates().await {
            Ok(status) => respond_serialized(conn, "200 OK", &status).await,
            Err(e) => error(conn, e.status(), &e.message()).await,
        },
        Route::UpdatesInstall => match platform.install_update() {
            Ok(()) => {
                let _ = respond_json(conn, "202 Accepted", r#"{"ok":true,"started":true}"#).await;
            }
            Err(e) => error(conn, e.status(), &e.message()).await,
        },
        Route::Values => {
            let language = String::from(request.query_param("lang").unwrap_or("en"));
            drop(buf);
            send_values(conn, platform, &language).await;
        }
        Route::Library => {
            // the server's list of types, fetched when old or missing; without
            // it (no server, offline, busy) the installed types only
            if platform.catalog_stale()
                && let Err(e) = platform.fetch_catalog().await
            {
                log::info!("device type list not fetched: {}", e.message());
            }
            let _ = respond_json(conn, "200 OK", &platform.library_json()).await;
        }
        Route::Definitions => {
            let _ = respond_json(conn, "200 OK", &platform.definitions_json()).await;
        }
        Route::DefinitionsUpload => {
            let Some(body) = read_body(conn, &request, MAX_DEFINITION_BODY).await else {
                error(conn, "400 Bad Request", "missing or too large body").await;
                return;
            };
            drop(buf);
            match platform.install_definition(&body).await {
                Ok(outcome) => {
                    drop(body);
                    let json = match outcome {
                        InstallOutcome::Installed { name, bytes } => {
                            serde_json::json!({ "ok": true, "name": name, "bytes": bytes })
                        }
                        InstallOutcome::Unchanged { name } => {
                            serde_json::json!({ "ok": true, "name": name, "unchanged": true })
                        }
                    };
                    respond_serialized(conn, "200 OK", &json).await;
                }
                Err(e) => error(conn, "400 Bad Request", &e).await,
            }
        }
        Route::DefinitionsDownload => {
            #[derive(serde::Deserialize)]
            struct Body {
                types: Vec<String>,
            }
            let Some(body) = json_body::<C, Body>(conn, &request, MAX_BODY).await else {
                return;
            };
            if let Some(bad) = body.types.iter().find(|t| !crate::defs::valid_type_name(t)) {
                let message = alloc::format!("invalid type name {bad:?}");
                return error(conn, "400 Bad Request", &message).await;
            }
            match platform.download_definitions(body.types) {
                Ok(()) => {
                    let _ =
                        respond_json(conn, "202 Accepted", r#"{"ok":true,"started":true}"#).await;
                }
                Err(e) => error(conn, e.status(), &e.message()).await,
            }
        }
        Route::DefinitionsRemove => {
            #[derive(serde::Deserialize)]
            struct Body {
                #[serde(rename = "type")]
                name: String,
            }
            let Some(body) = json_body::<C, Body>(conn, &request, MAX_BODY).await else {
                return;
            };
            match platform.remove_definition(&body.name) {
                Ok(()) => {
                    let _ = respond_json(conn, "200 OK", r#"{"ok":true}"#).await;
                }
                Err(e) => error(conn, "400 Bad Request", &e).await,
            }
        }
        Route::Devices => respond_serialized(conn, "200 OK", &platform.devices()).await,
        Route::DevicesSet => {
            let Some(body) =
                json_body::<C, Vec<DeviceSetting>>(conn, &request, MAX_LARGE_BODY).await
            else {
                return;
            };
            match platform.set_devices(&body).await {
                Ok(()) => respond_serialized(conn, "200 OK", &platform.devices()).await,
                Err(SaveError::Invalid(e)) => {
                    error(conn, "400 Bad Request", &alloc::format!("{e}")).await
                }
                Err(SaveError::Storage) => {
                    error(
                        conn,
                        "500 Internal Server Error",
                        "could not save the devices",
                    )
                    .await
                }
            }
        }
        Route::Mqtt => respond_serialized(conn, "200 OK", &platform.mqtt()).await,
        Route::MqttSet => {
            let Some(body) =
                json_body::<C, MqttSettingsUpdate>(conn, &request, MAX_LARGE_BODY).await
            else {
                return;
            };
            match platform.set_mqtt(&body).await {
                Ok(status) => respond_serialized(conn, "200 OK", &status).await,
                Err(SaveError::Invalid(e)) => error(conn, "400 Bad Request", &e.message()).await,
                Err(SaveError::Storage) => {
                    error(
                        conn,
                        "500 Internal Server Error",
                        "could not save the settings",
                    )
                    .await
                }
            }
        }
        Route::Update => {
            let params = OtaParams::from_request(&request);
            let initial = request.body.to_vec();
            drop(buf);
            platform.firmware_upload(conn, params, &initial).await;
        }
        Route::WebSocket(key) => {
            let key = String::from(key);
            // HTTP Basic lasts for the connection, a session as long as it lasts
            let session = caller.active_session();
            let basic = caller.basic();
            drop(buf);
            platform.websocket(conn, &key, basic, session).await;
        }
        Route::UpgradeRequired => {
            let _ = respond(
                conn,
                "426 Upgrade Required",
                "text/plain",
                b"WebSocket only\n",
            )
            .await;
        }
        Route::NotFound => {
            let _ = respond(conn, "404 Not Found", "text/plain", b"Not Found\n").await;
        }
    }
}

/// `POST /api/password`.
async fn password<C: Connection, P: Platform<C>>(
    conn: &mut C,
    platform: &P,
    request: &Request<'_>,
    caller: &P::Caller,
) {
    #[derive(serde::Deserialize)]
    struct Change {
        nonce: String,
        iterations: u32,
        salt: String,
        key: String,
        mac: String,
    }
    #[derive(serde::Deserialize)]
    struct NewKey {
        iterations: u32,
        salt: String,
        key: String,
    }
    #[derive(serde::Deserialize)]
    struct Remove {
        nonce: Option<String>,
        proof: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Body {
        change: Option<Change>,
        key: Option<NewKey>,
        /// absent: no change; `null`: the old way to remove it
        #[serde(default, deserialize_with = "present")]
        password: Option<Option<String>>,
        remove: Option<Remove>,
        allow_plain: Option<bool>,
    }
    /// `Some(None)` for an explicit `null`.
    fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
        serde::Deserialize::deserialize(d).map(Some)
    }
    let Some(body) = json_body::<C, Body>(conn, request, MAX_BODY).await else {
        return;
    };
    let op = match (body.change, body.key, body.password, body.remove) {
        (Some(c), None, None, None) => Some(PasswordOp::Change {
            nonce: c.nonce,
            iterations: c.iterations,
            salt: c.salt,
            key: c.key,
            mac: c.mac,
        }),
        (None, Some(k), None, None) => Some(PasswordOp::Key {
            iterations: k.iterations,
            salt: k.salt,
            key: k.key,
        }),
        (None, None, Some(Some(password)), None) => Some(PasswordOp::Plain(password)),
        (None, None, Some(None), None) => Some(PasswordOp::Remove(None)),
        (None, None, None, Some(r)) => Some(PasswordOp::Remove(r.nonce.zip(r.proof))),
        (None, None, None, None) => None,
        _ => {
            return error(
                conn,
                "400 Bad Request",
                "one of change, key, password, remove",
            )
            .await;
        }
    };
    if op.is_none() && body.allow_plain.is_none() {
        return error(conn, "400 Bad Request", "nothing to change").await;
    }
    if let Some(op) = op
        && let Err(e) = platform.set_password(op, caller).await
    {
        let status = match e {
            PasswordError::Forbidden(_) => "403 Forbidden",
            PasswordError::Invalid(_) => "400 Bad Request",
            PasswordError::Storage => "500 Internal Server Error",
        };
        return error(conn, status, &alloc::format!("{e}")).await;
    }
    if let Some(allow) = body.allow_plain
        && let Err(e) = platform.set_allow_plain(allow).await
    {
        return error(conn, "500 Internal Server Error", &alloc::format!("{e}")).await;
    }
    let _ = respond_json(conn, "200 OK", r#"{"ok":true}"#).await;
}

/// `POST /api/owner-keys` `{"add": ...}`: checks the key, then waits for
/// the owner's press of the button (a stolen password must not be enough to
/// make the adapter trust someone else's firmware), then trusts it.
async fn add_owner_key<C: Connection, P: Platform<C>>(
    conn: &mut C,
    platform: &P,
    id: &str,
    name: &str,
) {
    let id = match crate::ownerkeys::parse_id(id) {
        Ok(id) => id,
        Err(e) => return error(conn, "400 Bad Request", e.message()).await,
    };
    if let Err(e) = platform.check_owner_key(&id, name) {
        return error(conn, "400 Bad Request", e.message()).await;
    }
    let mut button = platform.confirm("trust a new owner key");
    if let Err(e) = button.claim() {
        let wait_ms = platform
            .button_pending_ms()
            .or_else(|| platform.button_waiting_ms())
            .unwrap_or(0);
        let json = serde_json::json!({ "error": e.message(), "wait_s": wait_ms.div_ceil(1000) });
        let _ = respond_json(
            conn,
            "409 Conflict",
            &serde_json::to_string(&json).unwrap_or_default(),
        )
        .await;
        return;
    }
    // the wait is longer than the connection's inactivity timeout
    conn.set_keep_alive(Some(10));
    match button.wait().await {
        Ok(()) => match platform.add_owner_key(id, name).await {
            Ok(slot) => {
                respond_serialized(
                    conn,
                    "200 OK",
                    &serde_json::json!({ "ok": true, "slot": slot }),
                )
                .await
            }
            Err(e) => error(conn, "400 Bad Request", &e).await,
        },
        Err(e) => error(conn, "403 Forbidden", e.message()).await,
    }
}

/// `GET /api/values`: streamed one value at a time (no `Content-Length`,
/// the end of the connection ends the body), so the heap never holds more
/// than one value's JSON.
async fn send_values<C: Connection, P: Platform<C>>(conn: &mut C, platform: &P, language: &str) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    if conn.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    if conn
        .write_all(platform.values_head_json(language).as_bytes())
        .await
        .is_err()
    {
        return;
    }
    let mut index = 0;
    while let Some(json) = platform.value_json(index, language) {
        if index > 0 && conn.write_all(b",").await.is_err() {
            return;
        }
        if conn.write_all(json.as_bytes()).await.is_err() {
            return;
        }
        index += 1;
    }
    let _ = conn.write_all(b"]}").await;
}

/// A file of the web interface; paths without a file extension get the
/// index page (the interface routes itself).
async fn file<C: Connection, P: Platform<C>>(conn: &mut C, platform: &P, path: &str) {
    let path = if path.is_empty() { "index.html" } else { path };
    let found = platform.file(path).or_else(|| {
        let last = path.rsplit('/').next().unwrap_or(path);
        (!last.contains('.'))
            .then(|| platform.file("index.html"))
            .flatten()
    });
    let Some(file) = found else {
        let _ = respond(conn, "404 Not Found", "text/plain", b"Not Found\n").await;
        return;
    };
    // hashed asset names never change; the index page must be fetched again
    let cache = if path.starts_with("assets/") {
        "Cache-Control: public, max-age=31536000, immutable\r\n"
    } else {
        "Cache-Control: no-cache\r\n"
    };
    let extra = alloc::format!(
        "{cache}{}",
        if file.gzip {
            "Content-Encoding: gzip\r\n"
        } else {
            ""
        }
    );
    let head = response_head_with("200 OK", file.content_type, file.data.len(), &extra);
    if conn.write_all(head.as_bytes()).await.is_ok() {
        let _ = conn.write_all(file.data).await;
    }
}

/// Answers, closes the connection (so the client sees the end instead of
/// waiting for a reset), then restarts.
async fn restart<C: Connection, P: Platform<C>>(conn: &mut C, platform: &P) -> ! {
    let _ = respond_json(conn, "200 OK", r#"{"ok":true,"restart":true}"#).await;
    conn.close().await;
    platform.restart().await
}

/// Reads the request body (at most `max` bytes) and parses it as JSON;
/// answers `400` itself and returns `None` if that fails.
async fn json_body<C: Connection, T: serde::de::DeserializeOwned>(
    conn: &mut C,
    request: &Request<'_>,
    max: usize,
) -> Option<T> {
    let Some(body) = read_body(conn, request, max).await else {
        error(conn, "400 Bad Request", "missing or too large body").await;
        return None;
    };
    match serde_json::from_slice(&body) {
        Ok(value) => Some(value),
        Err(e) => {
            error(
                conn,
                "400 Bad Request",
                &alloc::format!("invalid JSON: {e}"),
            )
            .await;
            None
        }
    }
}

/// The request body, if it has a length of at most `max`.
pub async fn read_body<C: Read>(
    conn: &mut C,
    request: &Request<'_>,
    max: usize,
) -> Option<Vec<u8>> {
    let len = request.content_length?;
    if len > max || request.body.len() > len {
        return None;
    }
    let mut body = Vec::with_capacity(len);
    body.extend_from_slice(request.body);
    let mut chunk = [0u8; 128];
    while body.len() < len {
        let want = (len - body.len()).min(chunk.len());
        match conn.read(&mut chunk[..want]).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    Some(body)
}

/// `{"error": message}` with `status`.
pub async fn error<C: Write>(conn: &mut C, status: &str, message: &str) {
    let json = serde_json::to_string(&serde_json::json!({ "error": message })).unwrap_or_default();
    let _ = respond_json(conn, status, &json).await;
}

async fn respond_serialized<C: Write, T: serde::Serialize>(conn: &mut C, status: &str, value: &T) {
    let json = serde_json::to_string(value).unwrap_or_default();
    let _ = respond_json(conn, status, &json).await;
}

pub async fn respond_json<C: Write>(
    conn: &mut C,
    status: &str,
    json: &str,
) -> Result<(), C::Error> {
    respond(conn, status, JSON, json.as_bytes()).await
}

/// [`respond_json`] that sets (`Some`) or deletes the session cookie.
async fn respond_with_cookie<C: Write>(
    conn: &mut C,
    status: &str,
    json: &str,
    session: Option<&session::Id>,
) -> Result<(), C::Error> {
    let extra = alloc::format!(
        "Set-Cookie: {}\r\nCache-Control: no-store\r\n",
        session::set_cookie(session)
    );
    conn.write_all(response_head_with(status, JSON, json.len(), &extra).as_bytes())
        .await?;
    conn.write_all(json.as_bytes()).await
}

pub async fn respond<C: Write>(
    conn: &mut C,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), C::Error> {
    conn.write_all(response_head(status, content_type, body.len()).as_bytes())
        .await?;
    conn.write_all(body).await
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
