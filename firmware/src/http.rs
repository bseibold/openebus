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
//! - `POST /api/password`       `{"password": ".." | null}`
//! - `POST /api/reboot`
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
use embassy_time::{Duration, Instant, Timer, with_timeout};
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

/// Largest accepted JSON request body.
const MAX_BODY: usize = 512;
/// Longest body of the requests that carry lists or certificates
/// (`/api/devices`, `/api/mqtt` with a CA certificate in PEM).
const MAX_LARGE_BODY: usize = 8192;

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
        match socket.read(&mut buf[len..]).await {
            Ok(0) | Err(_) => return,
            Ok(n) => len += n,
        }
        if let Some(request) = http::parse(&buf[..len]) {
            break request;
        }
    };

    #[cfg(feature = "test-hang")]
    if request.method == "POST" && request.path == "/api/test/hang" {
        if !auth::check_header(request.authorization).await {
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
    if route.needs_password() && !auth::check_header(request.authorization).await {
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
            let status = status_text(&status_info(wifi, &secure_boot));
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
            let json = status_json(
                &status_info(wifi, &secure_boot),
                &StatusExtra {
                    ssid: ssid.as_deref(),
                    password_set: auth::password_set(),
                    authorized: auth::verify_header(request.authorization),
                },
            );
            let _ = respond_json(socket, "200 OK", &json).await;
        }
        Route::Log => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
            if socket.write_all(head.as_bytes()).await.is_ok() {
                let _ = netlog::dump(socket).await;
            }
        }
        Route::Login => {
            if auth::check_header(request.authorization).await {
                let _ = respond_json(socket, "200 OK", r#"{"ok":true}"#).await;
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
        Route::Wifi | Route::WifiForget | Route::Reboot | Route::Update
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
        Route::Password => {
            #[derive(serde::Deserialize)]
            struct Body {
                password: Option<String>,
            }
            let Some(body) = json_body::<Body>(socket, &request).await else {
                return;
            };
            match auth::set(body.password.as_deref()).await {
                Ok(()) => {
                    let _ = respond_json(socket, "200 OK", r#"{"ok":true}"#).await;
                }
                Err(e @ auth::SetError::Invalid(_)) => {
                    error(socket, "400 Bad Request", &alloc::format!("{e}")).await
                }
                Err(e) => error(socket, "500 Internal Server Error", &alloc::format!("{e}")).await,
            }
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
            let json = openebus_device::values::types_json(&openebus_library::LIBRARY);
            let _ = respond_json(socket, "200 OK", &json).await;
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
            let authorized = auth::verify_header(request.authorization);
            drop(buf);
            ws::session(socket, &key, authorized).await;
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
        trusted_names: &crate::image::TRUSTED_KEY_NAMES,
        trusted_keys: &crate::image::TRUSTED_KEYS,
        secure_boot,
        chip_signed: crate::image::chip_signed(),
        uptime_secs: Instant::now().as_secs(),
        ip: wifi.ip(),
        rssi: wifi.rssi(),
        free_heap,
        heap_total: esp_alloc::HEAP.used() + free_heap,
        ram_total: crate::RAM_TOTAL,
        image_size,
        slot_size,
        flash_size: ReadStorage::capacity(&crate::flash()),
        tx_rest_ok: bus::tx_rest_ok(),
        config: config::get(),
        bus,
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

/// The running firmware as the reference for an update (upload or download).
pub fn running_firmware(secure_boot: Option<&SecureBootState>) -> Running<'_> {
    Running {
        metadata: crate::image::block()
            .metadata()
            .expect("firmware block is valid"),
        trusted_keys: &crate::image::TRUSTED_KEYS,
        secure_boot,
        secure_version: esp_bootloader_esp_idf::SECURE_VERSION,
        slot_size: crate::inactive_slot_size().unwrap_or(0),
        now_ms: || Instant::now().as_millis(),
    }
}

async fn update(socket: &mut TcpSocket<'_>, params: Option<OtaParams>, initial: &[u8]) {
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
    let running = running_firmware(secure_boot.as_ref());
    match ota::receive(socket, initial, params, &running, &mut sink, &mut chunk).await {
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
