//! HTTP server for normal operation (port 80):
//!
//! - `GET /`, `GET /assets/..`  web interface (embedded, gzipped)
//! - `GET /status`              status as text (for curl)
//! - `GET /api/status`          status as JSON
//! - `GET /api/log`             buffered log (survives restarts) as text
//! - `POST /api/login`          checks the password (HTTP Basic)
//! - `POST /api/config`         eBUS settings (JSON as in the WebSocket API)
//! - `POST /api/wifi`           `{"ssid", "password"}`, then restart
//! - `POST /api/wifi/forget`    restart into the setup access point
//! - `POST /api/factory-reset`  `{}` or `{"keep_wifi": true}`: delete all
//!   settings (but the network), restart
//! - `POST /api/password`       `{"password": ".." | null}`
//! - `POST /api/reboot`
//! - `POST /api/rollback/dismiss`  hide the last rollback in the status
//! - `GET /api/owner-keys`, `POST /api/owner-keys`  the owner's signing keys
//! - `GET /api/updates`, `POST /api/updates`  settings of the automatic updates
//! - `POST /api/updates/check`, `POST /api/updates/install`
//! - `POST /update?size=<bytes>&crc=<zlib crc32>[&signature=skip]`  firmware upload (OTA)
//! - `POST /api/test/hang`     only with the feature `test-hang`: hangs the executor (watchdog test)
//! - `GET /ws`                  WebSocket API (see `openebus-api`)
//!
//! Changes need the password (HTTP Basic, any user name) once one is set.
//! Parsing, routing, upload and status logic: `openebus_device::{http, ota, status}`.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Instant, Timer, with_deadline, with_timeout};
use embedded_io_async::Write;
use embedded_storage::{ReadStorage, Storage};
use esp_hal_wifimanager::WifiManager;
use log::{info, warn};
use openebus_api::ConfigUpdate;
use openebus_device::http::{self, MAX_HEAD, Request, Route, response_head, response_head_with};
use openebus_device::ota::{self, OtaOutcome, OtaParams, OtaSink, Running};
use openebus_device::secureboot::SecureBootState;
use openebus_device::status::{StatusExtra, StatusInfo, status_json, status_text};
use openebus_image::SECTOR_SIZE;

use crate::{auth, board, bus, config, mqtt, netlog, rollback, ui, updates, values, wifi, ws};

/// Number of HTTP workers (each serves one connection at a time; a WebSocket
/// client occupies one for as long as it is connected).
pub const WORKERS: usize = bus::MAX_CLIENTS;

/// Time for a new connection to send its request head; the body (uploads)
/// has the socket's 20 s per read.
const HEAD_TIMEOUT: Duration = Duration::from_secs(5);

/// Largest accepted JSON request body.
const MAX_BODY: usize = 512;
/// Longest body of the requests that carry lists or certificates
/// (`/api/devices`, `/api/mqtt` with a CA certificate in PEM).
const MAX_LARGE_BODY: usize = 8192;
/// Largest definition file (`POST /api/definitions`).
const MAX_DEFINITION_BODY: usize = 128 * 1024;

const JSON: &str = "application/json";

/// Serves one HTTP connection at a time.
#[embassy_executor::task(pool_size = WORKERS)]
pub async fn server(stack: Stack<'static>, wifi: &'static WifiManager) {
    let mut rx_buffer = [0u8; 4096];
    let mut tx_buffer = [0u8; 1024];
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx_buffer, &mut tx_buffer);
        socket.set_timeout(Some(Duration::from_secs(20)));
        if socket.accept(80).await.is_err() {
            continue;
        }
        handle(&mut socket, wifi).await;
        let _ = socket.flush().await;
        socket.close();
        Timer::after_millis(50).await;
        socket.abort();
    }
}

async fn handle(socket: &mut TcpSocket<'_>, wifi: &'static WifiManager) {
    crate::leds::network_activity();
    let mut buf = vec![0u8; MAX_HEAD];
    let mut len = 0;
    // idle or half-sent requests must not hold a worker for long
    let head_deadline = Instant::now() + HEAD_TIMEOUT;
    let request = loop {
        if len == buf.len() {
            let _ = respond(
                socket,
                "431 Request Header Fields Too Large",
                "text/plain",
                b"",
            )
            .await;
            return;
        }
        match with_deadline(head_deadline, socket.read(&mut buf[len..])).await {
            Ok(Ok(0) | Err(_)) | Err(_) => return,
            Ok(Ok(n)) => len += n,
        }
        if let Some(request) = http::parse(&buf[..len]) {
            break request;
        }
    };

    let caller = auth::caller(request.authorization, request.cookie).await;

    #[cfg(feature = "test-hang")]
    if request.method == "POST" && request.path == "/api/test/hang" {
        if !caller.authorized() {
            let _ = respond(
                socket,
                "401 Unauthorized",
                JSON,
                br#"{"error":"login required"}"#,
            )
            .await;
            return;
        }
        info!("test hook: blocking the executor, the watchdog must reset the chip");
        let _ = respond_json(socket, "200 OK", r#"{"ok":true,"hang":true}"#).await;
        let _ = socket.flush().await;
        Timer::after_millis(200).await;
        crate::watchdog::hang();
    }

    let route = http::route(&request);
    if route.needs_password() && !caller.authorized() {
        let _ = respond(
            socket,
            "401 Unauthorized",
            JSON,
            br#"{"error":"login required"}"#,
        )
        .await;
        return;
    }

    match route {
        Route::File(path) => file(socket, path).await,
        Route::StatusText => {
            let secure_boot = crate::secure_boot::state();
            let status = crate::trust::with_keys(|ids, names| {
                status_text(&status_info(wifi, &secure_boot, ids, names))
            });
            let _ = respond(
                socket,
                "200 OK",
                "text/plain; charset=utf-8",
                status.as_bytes(),
            )
            .await;
        }
        Route::Status => {
            let ssid = wifi::ssid();
            let secure_boot = crate::secure_boot::state();
            let json = crate::trust::with_keys(|ids, names| {
                status_json(
                    &status_info(wifi, &secure_boot, ids, names),
                    &StatusExtra {
                        ssid: ssid.as_deref(),
                        password_set: auth::password_set(),
                        authorized: caller.authorized(),
                        session: caller.session.map(|(_, info)| info),
                        allow_plain: auth::allow_plain(),
                        button_pending_s: auth::button_pending_ms().map(|ms| ms.div_ceil(1000)),
                    },
                )
            });
            let _ = respond_json(socket, "200 OK", &json).await;
        }
        Route::Log => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
            if socket.write_all(head.as_bytes()).await.is_ok() {
                let _ = netlog::dump(socket).await;
            }
        }
        Route::LoginChallenge => match auth::challenge() {
            Some(challenge) => {
                let json = serde_json::to_string(&challenge).unwrap_or_default();
                let _ = respond_json(socket, "200 OK", &json).await;
            }
            None => error(socket, "409 Conflict", "no password set").await,
        },
        Route::Login => {
            #[derive(serde::Deserialize)]
            struct Body {
                nonce: Option<String>,
                proof: Option<String>,
                password: Option<String>,
            }
            let Some(body) = json_body::<Body>(socket, &request).await else {
                return;
            };
            if !auth::password_set() {
                return error(socket, "409 Conflict", "no password set").await;
            }
            let ok = match (body.nonce, body.proof, body.password) {
                (Some(nonce), Some(proof), None) => auth::check_proof(&nonce, &proof).await,
                (None, None, Some(password)) => auth::check_plain(&password).await,
                _ => return error(socket, "400 Bad Request", "need nonce and proof").await,
            };
            if ok {
                let id = auth::new_session();
                let _ = respond_with_cookie(socket, "200 OK", r#"{"ok":true}"#, Some(&id)).await;
            } else {
                let _ = respond(
                    socket,
                    "401 Unauthorized",
                    JSON,
                    br#"{"error":"wrong password"}"#,
                )
                .await;
            }
        }
        Route::ButtonLogin => match auth::start_button() {
            Ok(id) => {
                let json = alloc::format!(
                    r#"{{"ok":true,"pending_s":{}}}"#,
                    openebus_device::session::PENDING_MS / 1000
                );
                let _ = respond_with_cookie(socket, "200 OK", &json, Some(&id)).await;
            }
            Err(auth::ButtonError::NoPassword) => {
                error(socket, "409 Conflict", "no password set").await
            }
            Err(auth::ButtonError::NoButton) => {
                error(
                    socket,
                    "409 Conflict",
                    "this adapter has no button the firmware reads: use the serial console",
                )
                .await
            }
            Err(auth::ButtonError::Busy(busy)) => {
                let json = alloc::format!(
                    r#"{{"error":"the button is waiting to confirm something else","wait_s":{}}}"#,
                    busy.remaining_ms.div_ceil(1000)
                );
                let _ = respond_json(socket, "409 Conflict", &json).await;
            }
        },
        Route::Logout => {
            if let Some((id, _)) = caller.session {
                auth::logout(&id);
            }
            let _ = respond_with_cookie(socket, "200 OK", r#"{"ok":true}"#, None).await;
        }
        Route::Config => {
            let Some(update) = json_body::<ConfigUpdate>(socket, &request).await else {
                return;
            };
            match config::update(&update).await {
                Ok(new) => {
                    let json = serde_json::to_string(&new).unwrap_or_default();
                    let _ = respond_json(socket, "200 OK", &json).await;
                }
                Err(e) => error(socket, "400 Bad Request", &alloc::format!("{e}")).await,
            }
        }
        Route::Wifi | Route::WifiForget | Route::FactoryReset | Route::Reboot | Route::Update
            if refuse_during_trial(socket, &route).await => {}
        Route::Wifi => {
            #[derive(serde::Deserialize)]
            struct Body {
                ssid: String,
                #[serde(default)]
                password: String,
            }
            let Some(body) = json_body::<Body>(socket, &request).await else {
                return;
            };
            match wifi::save(&body.ssid, &body.password).await {
                Ok(()) => {
                    let _ = respond_json(socket, "200 OK", r#"{"ok":true,"restart":true}"#).await;
                    restart(socket).await;
                }
                Err(e) => error(socket, "400 Bad Request", e).await,
            }
        }
        Route::WifiForget => match wifi::forget().await {
            Ok(()) => {
                let _ = respond_json(socket, "200 OK", r#"{"ok":true,"restart":true}"#).await;
                restart(socket).await;
            }
            Err(e) => error(socket, "500 Internal Server Error", e).await,
        },
        Route::FactoryReset => {
            #[derive(serde::Deserialize)]
            struct Body {
                #[serde(default)]
                keep_wifi: bool,
            }
            let Some(body) = json_body::<Body>(socket, &request).await else {
                return;
            };
            match crate::factory::reset(body.keep_wifi).await {
                Ok(_) => {
                    let _ = respond_json(socket, "200 OK", r#"{"ok":true,"restart":true}"#).await;
                    restart(socket).await;
                }
                Err(e) => error(socket, "500 Internal Server Error", e).await,
            }
        }
        Route::RollbackDismiss => {
            crate::rollback::dismiss().await;
            let _ = respond_json(socket, "200 OK", r#"{"ok":true}"#).await;
        }
        Route::OwnerKeys => {
            let keys: Vec<serde_json::Value> = crate::trust::owner_keys()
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
                "slots": openebus_device::ownerkeys::SLOTS,
                "builtin": crate::image::TRUSTED_KEY_NAMES,
                "keys": keys,
            });
            let _ = respond_json(
                socket,
                "200 OK",
                &serde_json::to_string(&json).unwrap_or_default(),
            )
            .await;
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
            let Some(body) = json_body::<Body>(socket, &request).await else {
                return;
            };
            match body {
                Body::Remove(slot) => match crate::trust::remove(slot).await {
                    Ok(_) => {
                        let _ = respond_json(socket, "200 OK", r#"{"ok":true}"#).await;
                    }
                    Err(e) => error(socket, "400 Bad Request", &e).await,
                },
                Body::Add(add) => add_owner_key(socket, &add.id, &add.name).await,
            }
        }
        Route::Password => {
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
            fn present<'de, D: serde::Deserializer<'de>>(
                d: D,
            ) -> Result<Option<Option<String>>, D::Error> {
                serde::Deserialize::deserialize(d).map(Some)
            }
            let Some(body) = json_body::<Body>(socket, &request).await else {
                return;
            };
            let op = match (body.change, body.key, body.password, body.remove) {
                (Some(c), None, None, None) => Some(auth::PasswordOp::Change {
                    nonce: c.nonce,
                    iterations: c.iterations,
                    salt: c.salt,
                    key: c.key,
                    mac: c.mac,
                }),
                (None, Some(k), None, None) => Some(auth::PasswordOp::Key {
                    iterations: k.iterations,
                    salt: k.salt,
                    key: k.key,
                }),
                (None, None, Some(Some(password)), None) => Some(auth::PasswordOp::Plain(password)),
                (None, None, Some(None), None) => Some(auth::PasswordOp::Remove(None)),
                (None, None, None, Some(r)) => Some(auth::PasswordOp::Remove(r.nonce.zip(r.proof))),
                (None, None, None, None) => None,
                _ => {
                    return error(
                        socket,
                        "400 Bad Request",
                        "one of change, key, password, remove",
                    )
                    .await;
                }
            };
            if op.is_none() && body.allow_plain.is_none() {
                return error(socket, "400 Bad Request", "nothing to change").await;
            }
            if let Some(op) = op
                && let Err(e) = auth::set_password(op, &caller).await
            {
                let status = match e {
                    auth::SetError::Forbidden(_) => "403 Forbidden",
                    auth::SetError::Invalid(_) => "400 Bad Request",
                    auth::SetError::Storage => "500 Internal Server Error",
                };
                return error(socket, status, &alloc::format!("{e}")).await;
            }
            if let Some(allow) = body.allow_plain
                && let Err(e) = auth::set_allow_plain(allow).await
            {
                return error(socket, "500 Internal Server Error", &alloc::format!("{e}")).await;
            }
            let _ = respond_json(socket, "200 OK", r#"{"ok":true}"#).await;
        }
        Route::Reboot => {
            let _ = respond_json(socket, "200 OK", r#"{"ok":true,"restart":true}"#).await;
            restart(socket).await;
        }
        Route::Updates => {
            let json = serde_json::to_string(&updates::status()).unwrap_or_default();
            let _ = respond_json(socket, "200 OK", &json).await;
        }
        Route::UpdatesSet => {
            let Some(update) =
                json_body::<openebus_device::updates::SettingsUpdate>(socket, &request).await
            else {
                return;
            };
            match updates::set_settings(&update).await {
                Ok(status) => {
                    let json = serde_json::to_string(&status).unwrap_or_default();
                    let _ = respond_json(socket, "200 OK", &json).await;
                }
                Err(e) => error(socket, "400 Bad Request", &e).await,
            }
        }
        Route::UpdatesCheck => match updates::check_now().await {
            Ok(status) => {
                let json = serde_json::to_string(&status).unwrap_or_default();
                let _ = respond_json(socket, "200 OK", &json).await;
            }
            Err(e) => error(socket, e.status(), &e.message()).await,
        },
        Route::UpdatesInstall => match updates::install_now() {
            Ok(()) => {
                let _ = respond_json(socket, "202 Accepted", r#"{"ok":true,"started":true}"#).await;
            }
            Err(e) => error(socket, e.status(), &e.message()).await,
        },
        Route::Values => {
            let language = request.query_param("lang").unwrap_or("en");
            let language = String::from(language);
            drop(buf);
            send_values(socket, &language).await;
        }
        Route::Library => {
            // the server's list of types, fetched when old or missing; without
            // it (no server, offline, busy) the installed types only
            if crate::defs::catalog_stale()
                && let Err(e) = updates::catalog_now().await
            {
                info!("device type list not fetched: {}", e.message());
            }
            let json = crate::defs::library_json();
            let _ = respond_json(socket, "200 OK", &json).await;
        }
        Route::Definitions => {
            let json = crate::defs::status_json();
            let _ = respond_json(socket, "200 OK", &json).await;
        }
        Route::DefinitionsUpload => {
            let Some(body) = read_body(socket, &request, MAX_DEFINITION_BODY).await else {
                error(socket, "400 Bad Request", "missing or too large body").await;
                return;
            };
            drop(buf);
            match crate::defs::install(&body, crate::defs::Source::Upload).await {
                Ok(outcome) => {
                    drop(body);
                    let json = match outcome {
                        crate::defs::InstallOutcome::Installed { name, bytes } => alloc::format!(
                            r#"{{"ok":true,"name":{},"bytes":{bytes}}}"#,
                            serde_json::to_string(&name).unwrap_or_default()
                        ),
                        crate::defs::InstallOutcome::Unchanged { name } => alloc::format!(
                            r#"{{"ok":true,"name":{},"unchanged":true}}"#,
                            serde_json::to_string(&name).unwrap_or_default()
                        ),
                    };
                    let _ = respond_json(socket, "200 OK", &json).await;
                }
                Err(e) => error(socket, "400 Bad Request", &e).await,
            }
        }
        Route::DefinitionsDownload => {
            #[derive(serde::Deserialize)]
            struct Body {
                types: Vec<String>,
            }
            let Some(body) = json_body::<Body>(socket, &request).await else {
                return;
            };
            if let Some(bad) = body
                .types
                .iter()
                .find(|t| !openebus_device::defs::valid_type_name(t))
            {
                let message = alloc::format!("invalid type name {bad:?}");
                error(socket, "400 Bad Request", &message).await;
                return;
            }
            match updates::definitions_now(body.types) {
                Ok(()) => {
                    let _ =
                        respond_json(socket, "202 Accepted", r#"{"ok":true,"started":true}"#).await;
                }
                Err(e) => error(socket, e.status(), &e.message()).await,
            }
        }
        Route::DefinitionsRemove => {
            #[derive(serde::Deserialize)]
            struct Body {
                #[serde(rename = "type")]
                name: String,
            }
            let Some(body) = json_body::<Body>(socket, &request).await else {
                return;
            };
            match crate::defs::remove(&body.name) {
                Ok(()) => {
                    let _ = respond_json(socket, "200 OK", r#"{"ok":true}"#).await;
                }
                Err(e) => error(socket, "400 Bad Request", &e).await,
            }
        }
        Route::Devices => {
            let json = serde_json::to_string(&values::settings()).unwrap_or_default();
            let _ = respond_json(socket, "200 OK", &json).await;
        }
        Route::DevicesSet => {
            let Some(body) = json_body_max::<Vec<openebus_device::values::DeviceSetting>>(
                socket,
                &request,
                MAX_LARGE_BODY,
            )
            .await
            else {
                return;
            };
            match values::set(&body).await {
                Ok(()) => {
                    let json = serde_json::to_string(&values::settings()).unwrap_or_default();
                    let _ = respond_json(socket, "200 OK", &json).await;
                }
                Err(values::SetError::Invalid(e)) => {
                    error(socket, "400 Bad Request", &alloc::format!("{e}")).await
                }
                Err(values::SetError::Storage) => {
                    error(
                        socket,
                        "500 Internal Server Error",
                        "could not save the devices",
                    )
                    .await
                }
            }
        }
        Route::Mqtt => {
            let json = serde_json::to_string(&mqtt::status()).unwrap_or_default();
            let _ = respond_json(socket, "200 OK", &json).await;
        }
        Route::MqttSet => {
            let Some(body) = json_body_max::<openebus_device::mqtt::MqttSettingsUpdate>(
                socket,
                &request,
                MAX_LARGE_BODY,
            )
            .await
            else {
                return;
            };
            match mqtt::set(&body).await {
                Ok(status) => {
                    let json = serde_json::to_string(&status).unwrap_or_default();
                    let _ = respond_json(socket, "200 OK", &json).await;
                }
                Err(mqtt::SetError::Invalid(e)) => {
                    error(socket, "400 Bad Request", &e.message()).await
                }
                Err(mqtt::SetError::Storage) => {
                    error(
                        socket,
                        "500 Internal Server Error",
                        "could not save the settings",
                    )
                    .await
                }
            }
        }
        Route::Update => {
            let initial = request.body.to_vec();
            update(socket, OtaParams::from_request(&request), &initial).await
        }
        Route::WebSocket(key) => {
            let key = String::from(key);
            // HTTP Basic lasts for the connection, a session as long as it lasts
            let session = caller.active_session();
            let basic = caller.basic;
            drop(buf);
            let Some(_slot) = ws::Slot::take(bus::MAX_API_CLIENTS) else {
                warn!("API: too many WebSocket clients");
                let _ = respond(
                    socket,
                    "503 Service Unavailable",
                    JSON,
                    br#"{"error":"too many WebSocket clients"}"#,
                )
                .await;
                return;
            };
            ws::session(socket, &key, basic, session).await;
        }
        Route::UpgradeRequired => {
            let _ = respond(
                socket,
                "426 Upgrade Required",
                "text/plain",
                b"WebSocket only\n",
            )
            .await;
        }
        Route::NotFound => {
            let _ = respond(socket, "404 Not Found", "text/plain", b"Not Found\n").await;
        }
    }
}

/// `GET /api/values`: streamed one value at a time (no `Content-Length`,
/// the end of the connection ends the body), so the heap never holds more
/// than one value's JSON.
async fn send_values(socket: &mut TcpSocket<'_>, language: &str) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    if socket.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    if socket
        .write_all(values::head_json(language).as_bytes())
        .await
        .is_err()
    {
        return;
    }
    let mut index = 0;
    while let Some(json) = values::value_json(index, language) {
        if index > 0 && socket.write_all(b",").await.is_err() {
            return;
        }
        if socket.write_all(json.as_bytes()).await.is_err() {
            return;
        }
        index += 1;
    }
    let _ = socket.write_all(b"]}").await;
}

/// Refuses requests that restart the adapter or replace the previous
/// firmware while a new firmware is on trial (see `rollback`); `true` if it
/// answered.
async fn refuse_during_trial(socket: &mut TcpSocket<'_>, route: &Route<'_>) -> bool {
    let Some(secs) = rollback::trial_remaining() else {
        return false;
    };
    let message = rollback::trial_refusal(secs);
    warn!("refused during the firmware trial: {message}");
    if matches!(route, Route::Update) {
        // the upload tools read a plain `ERROR:` line
        let body = alloc::format!("ERROR:{message}\n");
        let _ = respond(socket, "409 Conflict", "text/plain", body.as_bytes()).await;
    } else {
        error(socket, "409 Conflict", &message).await;
    }
    true
}

/// A file of the web interface; paths without a file extension get the
/// index page (the interface routes itself).
async fn file(socket: &mut TcpSocket<'_>, path: &str) {
    let path = if path.is_empty() { "index.html" } else { path };
    let found = ui::file(path).or_else(|| {
        let last = path.rsplit('/').next().unwrap_or(path);
        (!last.contains('.'))
            .then(|| ui::file("index.html"))
            .flatten()
    });
    let Some(file) = found else {
        let _ = respond(socket, "404 Not Found", "text/plain", b"Not Found\n").await;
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
    if socket.write_all(head.as_bytes()).await.is_ok() {
        let _ = socket.write_all(file.data).await;
    }
}

/// Reads the request body (at most [`MAX_BODY`] bytes) and parses it as JSON;
/// answers `400` itself and returns `None` if that fails.
async fn json_body<T: serde::de::DeserializeOwned>(
    socket: &mut TcpSocket<'_>,
    request: &Request<'_>,
) -> Option<T> {
    json_body_max(socket, request, MAX_BODY).await
}

/// [`json_body`] with a body of at most `max` bytes.
async fn json_body_max<T: serde::de::DeserializeOwned>(
    socket: &mut TcpSocket<'_>,
    request: &Request<'_>,
    max: usize,
) -> Option<T> {
    let Some(body) = read_body(socket, request, max).await else {
        error(socket, "400 Bad Request", "missing or too large body").await;
        return None;
    };
    match serde_json::from_slice(&body) {
        Ok(value) => Some(value),
        Err(e) => {
            error(
                socket,
                "400 Bad Request",
                &alloc::format!("invalid JSON: {e}"),
            )
            .await;
            None
        }
    }
}

async fn read_body(
    socket: &mut TcpSocket<'_>,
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
        match socket.read(&mut chunk[..want]).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    Some(body)
}

async fn error(socket: &mut TcpSocket<'_>, status: &str, message: &str) {
    let json = serde_json::to_string(&serde_json::json!({ "error": message })).unwrap_or_default();
    let _ = respond_json(socket, status, &json).await;
}

/// Finishes the answer, closes the connection (so the client sees the end
/// instead of waiting for a reset), then restarts.
async fn restart(socket: &mut TcpSocket<'_>) -> ! {
    close(socket).await;
    wifi::restart_after(200).await
}

/// Sends what is pending, then the FIN, and waits (at most 1 s) until the
/// peer acknowledged it.
async fn close(socket: &mut TcpSocket<'_>) {
    use embassy_net::tcp::State;
    let _ = with_timeout(Duration::from_secs(1), socket.flush()).await;
    socket.close();
    let _ = with_timeout(Duration::from_secs(1), async {
        while matches!(
            socket.state(),
            State::Established | State::CloseWait | State::FinWait1 | State::Closing
        ) {
            Timer::after_millis(10).await;
        }
    })
    .await;
}

async fn respond_json(
    socket: &mut TcpSocket<'_>,
    status: &str,
    json: &str,
) -> Result<(), embassy_net::tcp::Error> {
    respond(socket, status, JSON, json.as_bytes()).await
}

/// [`respond_json`] that sets (`Some`) or deletes the session cookie.
async fn respond_with_cookie(
    socket: &mut TcpSocket<'_>,
    status: &str,
    json: &str,
    session: Option<&openebus_device::session::Id>,
) -> Result<(), embassy_net::tcp::Error> {
    let extra = alloc::format!(
        "Set-Cookie: {}\r\nCache-Control: no-store\r\n",
        openebus_device::session::set_cookie(session)
    );
    socket
        .write_all(http::response_head_with(status, JSON, json.len(), &extra).as_bytes())
        .await?;
    socket.write_all(json.as_bytes()).await
}

async fn respond(
    socket: &mut TcpSocket<'_>,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), embassy_net::tcp::Error> {
    socket
        .write_all(response_head(status, content_type, body.len()).as_bytes())
        .await?;
    socket.write_all(body).await
}

fn status_info<'a>(
    wifi: &WifiManager,
    secure_boot: &'a openebus_device::secureboot::SecureBootState,
    trusted_keys: &'a [[u8; 32]],
    trusted_names: &'a [&'a str],
) -> StatusInfo<'a> {
    let (bus, arbitration) = bus::stats();
    let (image_size, slot_size) = crate::image_and_slot_size();
    let free_heap = esp_alloc::HEAP.free();
    StatusInfo {
        version: crate::VERSION,
        commit: crate::COMMIT,
        build: crate::BUILD,
        board: board::NAME,
        board_id: board::ID,
        channel: env!("OPENEBUS_CHANNEL"),
        dirty: crate::image::FIRMWARE_BLOCK
            .metadata()
            .is_ok_and(|m| m.dirty()),
        build_time: crate::image::FIRMWARE_BLOCK
            .metadata()
            .map_or(0, |m| m.build_time),
        secure_version: esp_bootloader_esp_idf::SECURE_VERSION,
        signature: crate::image::signature(),
        trusted_names,
        trusted_keys,
        secure_boot,
        chip_signed: crate::image::chip_signed(),
        uptime_secs: Instant::now().as_secs(),
        ip: wifi.ip(),
        rssi: wifi.rssi(),
        free_heap,
        heap_total: esp_alloc::HEAP.used() + free_heap,
        heap_peak: crate::memstats::heap_peak(),
        stack_total: crate::memstats::stack().0,
        stack_peak: crate::memstats::stack().1,
        ram_total: crate::RAM_TOTAL,
        image_size,
        slot_size,
        flash_size: ReadStorage::capacity(&crate::flash()),
        tx_rest_ok: bus::tx_rest_ok(),
        config: config::get(),
        bus,
        losses: bus::losses(),
        arbitration,
        log_port: netlog::PORT,
        updates: updates::status(),
        rollback: crate::rollback::status(),
    }
}

/// The inactive app slot, via esp-hal-ota.
pub struct FlashSink {
    ota: esp_hal_ota::Ota<crate::Flash>,
    /// offset and size of the slot written to
    slot: Option<(u32, u32)>,
    size: u32,
}

impl OtaSink for FlashSink {
    type Error = esp_hal_ota::Error;

    fn begin(&mut self, params: OtaParams) -> Result<(), Self::Error> {
        self.size = params.size;
        self.ota.begin(params.size, params.crc)
    }

    fn write(&mut self, chunk: &[u8]) -> Result<bool, Self::Error> {
        self.ota.write(chunk)
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        self.clear_stale_sector()?;
        // what the adapter looks like now, for the trial of the new firmware
        crate::rollback::record_update(self.ota.booted_partition(), self.slot);
        // activated as `New`: the new firmware's first boot starts a trial,
        // it rolls back unless it confirms itself (`rollback.rs`)
        self.ota.finish(true)
    }
}

impl FlashSink {
    /// The sink writing to the inactive slot; `None` if the OTA data cannot
    /// be opened.
    pub fn open() -> Result<Self, esp_hal_ota::Error> {
        Ok(Self {
            ota: esp_hal_ota::Ota::new(crate::flash())?,
            slot: crate::inactive_slot(),
            size: 0,
        })
    }

    /// Flash is only rewritten where the new image lies, so a signature
    /// sector of an earlier, longer image could survive right behind it and
    /// be taken for this image's (an unsigned upload would look signed or
    /// invalid). Blank the sector after the image's last 4096 boundary.
    fn clear_stale_sector(&mut self) -> Result<(), esp_hal_ota::Error> {
        let Some((offset, slot_size)) = self.slot else {
            return Ok(());
        };
        let end = self.size.next_multiple_of(SECTOR_SIZE as u32);
        if end + SECTOR_SIZE as u32 > slot_size {
            return Ok(());
        }
        let blank = vec![0xffu8; SECTOR_SIZE];
        Storage::write(&mut crate::flash(), offset + end, &blank).map_err(|e| {
            warn!("OTA: clearing the sector after the image failed: {e:?}");
            esp_hal_ota::Error::Flash
        })
    }
}

/// `POST /api/owner-keys` `{"add": ...}`: checks the key, then waits for
/// the owner's press of the button (a stolen password must not be enough to
/// make the adapter trust someone else's firmware), then trusts it.
async fn add_owner_key(socket: &mut TcpSocket<'_>, id: &str, name: &str) {
    use openebus_device::ota::Confirm;
    let id = match openebus_device::ownerkeys::parse_id(id) {
        Ok(id) => id,
        Err(e) => return error(socket, "400 Bad Request", e.message()).await,
    };
    if let Err(e) = crate::trust::check_add(&id, name) {
        return error(socket, "400 Bad Request", e.message()).await;
    }
    let mut button = crate::leds::ConfirmButton {
        what: "trust a new owner key",
    };
    if let Err(e) = button.claim() {
        let wait_ms = auth::button_pending_ms()
            .or_else(crate::leds::confirm_waiting_ms)
            .unwrap_or(0);
        let json = serde_json::json!({ "error": e.message(), "wait_s": wait_ms.div_ceil(1000) });
        let _ = respond_json(
            socket,
            "409 Conflict",
            &serde_json::to_string(&json).unwrap_or_default(),
        )
        .await;
        return;
    }
    // the wait is longer than the socket's inactivity timeout
    socket.set_keep_alive(Some(Duration::from_secs(10)));
    match button.wait().await {
        Ok(()) => match crate::trust::add(id, name).await {
            Ok(slot) => {
                let json = serde_json::json!({ "ok": true, "slot": slot });
                let _ = respond_json(
                    socket,
                    "200 OK",
                    &serde_json::to_string(&json).unwrap_or_default(),
                )
                .await;
            }
            Err(e) => error(socket, "400 Bad Request", &e).await,
        },
        Err(e) => error(socket, "403 Forbidden", e.message()).await,
    }
}

/// The running firmware as the reference for an update (upload or
/// download); `trusted_keys` from [`crate::trust::keys`].
pub fn running_firmware<'a>(
    secure_boot: Option<&'a SecureBootState>,
    trusted_keys: &'a [[u8; 32]],
) -> Running<'a> {
    Running {
        metadata: crate::image::block()
            .metadata()
            .expect("firmware block is valid"),
        trusted_keys,
        secure_boot,
        secure_version: esp_bootloader_esp_idf::SECURE_VERSION,
        slot_size: crate::inactive_slot_size().unwrap_or(0),
        now_ms: || Instant::now().as_millis(),
    }
}

static OTA_UPLOAD: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// A firmware upload is being written.
pub fn ota_in_progress() -> bool {
    OTA_UPLOAD.load(core::sync::atomic::Ordering::Acquire)
}

/// Clears [`OTA_UPLOAD`] when the upload ends, however it ends.
struct UploadGuard;

impl Drop for UploadGuard {
    fn drop(&mut self) {
        OTA_UPLOAD.store(false, core::sync::atomic::Ordering::Release);
    }
}

async fn update(socket: &mut TcpSocket<'_>, params: Option<OtaParams>, initial: &[u8]) {
    if crate::migrate::busy() {
        let _ = respond(
            socket,
            "409 Conflict",
            "text/plain",
            b"ERROR:the partition table is being migrated, try again in a minute\n",
        )
        .await;
        return;
    }
    OTA_UPLOAD.store(true, core::sync::atomic::Ordering::Release);
    let _guard = UploadGuard;
    let Some(params) = params else {
        let _ = respond(
            socket,
            "400 Bad Request",
            "text/plain",
            b"ERROR:bad request\n",
        )
        .await;
        return;
    };
    info!(
        "OTA update started: {} bytes, crc {:#010x}",
        params.size, params.crc
    );
    let mut sink = match esp_hal_ota::Ota::new(crate::flash()) {
        Ok(ota) => FlashSink {
            ota,
            slot: crate::inactive_slot(),
            size: 0,
        },
        Err(e) => {
            // esp-hal-ota hides the cause; read the partition table directly
            let mut flash = crate::flash();
            let mut head = [0u8; 4];
            let read = ReadStorage::read(&mut flash, 0x8000, &mut head);
            warn!(
                "OTA init failed: {e:?} (flash size {} bytes, partition table at 0x8000: {read:?} {head:02x?})",
                ReadStorage::capacity(&flash)
            );
            let _ = respond(
                socket,
                "500 Internal Server Error",
                "text/plain",
                b"ERROR:ota init\n",
            )
            .await;
            return;
        }
    };
    let mut chunk = vec![0u8; 4096];
    let secure_boot = crate::secure_boot::enforced();
    let trusted = crate::trust::keys();
    let running = running_firmware(secure_boot.as_ref(), &trusted);
    // the wait for the button can be longer than the socket's inactivity
    // timeout: keep-alive probes keep the peer answering
    socket.set_keep_alive(Some(Duration::from_secs(10)));
    let confirm = crate::leds::ConfirmButton {
        what: "install firmware not signed by a trusted key",
    };
    match ota::receive(
        socket, initial, params, &running, &mut sink, &mut chunk, confirm,
    )
    .await
    {
        OtaOutcome::Done => {
            info!("OTA update complete, restarting");
            close(socket).await;
            Timer::after_millis(200).await;
            crate::leds::restart().await;
        }
        OtaOutcome::Failed(error) => warn!("OTA update failed: {}", error.message()),
        OtaOutcome::Rejected(error) => {
            warn!("OTA update rejected: {}", error.message());
            // rejected on the header: nothing was streamed yet
            let _ = respond(
                socket,
                error.http_status(),
                "text/plain",
                alloc::format!("ERROR:{}\n", error.message()).as_bytes(),
            )
            .await;
        }
    }
}
