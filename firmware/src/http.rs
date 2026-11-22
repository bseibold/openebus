//! HTTP server for normal operation (port 80):
//!
//! - `GET /`        status (text)
//! - `GET /ws`      WebSocket API (see `openebus-api`)
//! - `GET /update`  firmware upload page
//! - `POST /update?size=<bytes>&crc=<zlib crc32>` firmware upload (OTA)
//!
//! Parsing, routing, upload and status logic: `openebus_device::{http, ota, status}`.
//! The upload page and protocol are the ones of esp-hal-wifimanager's
//! provisioning AP (MIT licensed), so the same page works in both modes.

use alloc::string::String;
use alloc::vec;

use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::Write;
use embedded_storage::ReadStorage;
use esp_hal_wifimanager::WifiManager;
use log::{info, warn};
use openebus_device::http::{self, MAX_HEAD, Route, response_head};
use openebus_device::ota::{self, OtaOutcome, OtaParams, OtaSink};
use openebus_device::status::{StatusInfo, status_text};

use crate::{board, bus, config, netlog, ws};

/// The upload page shipped with esp-hal-wifimanager.
const UPDATE_PAGE: &str = include_str!("../patches/esp-hal-wifimanager/src/update.html");

/// Number of HTTP workers (each serves one connection at a time; a WebSocket
/// client occupies one for as long as it is connected).
pub const WORKERS: usize = bus::MAX_CLIENTS;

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

    match http::route(&request) {
        Route::Status => {
            let status = status(wifi);
            let _ = respond(
                socket,
                "200 OK",
                "text/plain; charset=utf-8",
                status.as_bytes(),
            )
            .await;
        }
        Route::UpdatePage => {
            let _ = respond(
                socket,
                "200 OK",
                "text/html; charset=utf-8",
                UPDATE_PAGE.as_bytes(),
            )
            .await;
        }
        Route::Update => {
            let initial = request.body.to_vec();
            update(socket, OtaParams::from_request(&request), &initial).await
        }
        Route::WebSocket(key) => {
            let key = String::from(key);
            drop(buf);
            ws::session(socket, &key).await;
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

fn status(wifi: &WifiManager) -> String {
    let (bus, arbitration) = bus::stats();
    status_text(&StatusInfo {
        version: crate::VERSION,
        commit: crate::COMMIT,
        build: crate::BUILD,
        board: board::NAME,
        uptime_secs: Instant::now().as_secs(),
        ip: wifi.ip(),
        rssi: wifi.rssi(),
        free_heap: esp_alloc::HEAP.free(),
        config: config::get(),
        bus,
        arbitration,
        log_port: netlog::PORT,
    })
}

/// The inactive app slot, via esp-hal-ota.
struct FlashSink(esp_hal_ota::Ota<crate::Flash>);

impl OtaSink for FlashSink {
    type Error = esp_hal_ota::Error;

    fn write(&mut self, chunk: &[u8]) -> Result<bool, Self::Error> {
        self.0.write(chunk)
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        // booted as `New`: a rollback-capable bootloader falls back unless the
        // new firmware confirms itself (see `confirm_boot` in main.rs)
        self.0.finish(true)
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
        Ok(ota) => FlashSink(ota),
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
    if let Err(e) = sink.0.begin(params.size, params.crc) {
        warn!("OTA begin failed: {e:?}");
        let _ = respond(
            socket,
            "500 Internal Server Error",
            "text/plain",
            b"ERROR:ota begin\n",
        )
        .await;
        return;
    }

    let mut chunk = vec![0u8; 4096];
    match ota::receive(socket, initial, params, &mut sink, &mut chunk).await {
        OtaOutcome::Done => {
            info!("OTA update complete, restarting");
            Timer::after_millis(500).await;
            esp_hal::system::software_reset();
        }
        OtaOutcome::Failed(reason) => warn!("OTA update failed: {reason}"),
    }
}
