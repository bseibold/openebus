//! HTTP server for normal operation (port 80): accepts connections and
//! serves each with [`openebus_device::server`] (routes, password, answers),
//! which reaches the adapter through [`device`]: the generic
//! `openebus_device::device::Device` on the adapter's statics, with the
//! [`EspBoard`] for what is specific to the hardware (the firmware upload
//! into flash, the log, the status of the chip, WiFi, restart).

use alloc::string::String;
use alloc::vec;

use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Instant, Timer, with_deadline, with_timeout};
use embedded_io_async::{ErrorType, Read, Write};
use embedded_storage::{ReadStorage, Storage};
use esp_hal_wifimanager::WifiManager;
use log::{info, warn};
use openebus_device::device::{Board, BoardConn, BoardInfo, Device, Parts};
use openebus_device::ota::{self, OtaOutcome, OtaParams, OtaSink, Running};
use openebus_device::secureboot::SecureBootState;
use openebus_device::server::{self, Connection, respond};
use openebus_image::SECTOR_SIZE;

use crate::hal::Esp;
use crate::{auth, board, bus, config, mqtt, netlog, rollback, ui, updates, values, wifi, ws};

/// Number of HTTP workers (each serves one connection at a time; a WebSocket
/// client occupies one for as long as it is connected).
pub const WORKERS: usize = bus::MAX_CLIENTS;

/// Serves one HTTP connection at a time.
#[embassy_executor::task(pool_size = WORKERS)]
pub async fn server(stack: Stack<'static>, wifi: &'static WifiManager) {
    let mut rx_buffer = [0u8; 4096];
    let mut tx_buffer = [0u8; 1024];
    let device = device(wifi);
    loop {
        let mut conn = Conn(TcpSocket::new(stack, &mut rx_buffer, &mut tx_buffer));
        conn.0.set_timeout(Some(Duration::from_secs(20)));
        if conn.0.accept(80).await.is_err() {
            continue;
        }
        server::handle(&mut conn, &device).await;
        let _ = conn.0.flush().await;
        conn.0.close();
        Timer::after_millis(50).await;
        conn.0.abort();
    }
}

/// A TCP connection of the server.
pub struct Conn<'a>(pub TcpSocket<'a>);

impl ErrorType for Conn<'_> {
    type Error = embassy_net::tcp::Error;
}

impl Read for Conn<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.0.read(buf).await
    }
}

impl Write for Conn<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.0.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush().await
    }
}

impl Connection for Conn<'_> {
    fn set_keep_alive(&mut self, secs: Option<u64>) {
        self.0.set_keep_alive(secs.map(Duration::from_secs));
    }

    fn set_timeout(&mut self, secs: Option<u64>) {
        self.0.set_timeout(secs.map(Duration::from_secs));
    }

    fn peer(&self) -> impl core::fmt::Debug {
        self.0.remote_endpoint()
    }

    async fn readable(&mut self) {
        // waiting for data does not notice a close (smoltcp only wakes
        // readers for data): the session checks `is_open` now and then
        self.0.wait_read_ready().await;
    }

    fn is_open(&self) -> bool {
        self.0.state() == embassy_net::tcp::State::Established
    }

    async fn read_until(
        &mut self,
        buf: &mut [u8],
        deadline_ms: u64,
    ) -> Option<Result<usize, Self::Error>> {
        with_deadline(Instant::from_millis(deadline_ms), self.0.read(buf))
            .await
            .ok()
    }

    async fn close(&mut self) {
        close(&mut self.0).await;
    }
}

/// What is specific to the adapter; the rest of the HTTP server's
/// [`Platform`] is `openebus_device::device::Device`.
pub struct EspBoard {
    wifi: &'static WifiManager,
}

/// The adapter's [`Device`]: its statics, the HAL, and the [`EspBoard`].
pub fn device(wifi: &'static WifiManager) -> Device<'static, Esp, EspBoard> {
    Device::new(
        Parts {
            settings: config::settings(),
            login: auth::login(),
            owners: crate::trust::store(),
            defs: crate::defs::store(),
            values: values::store(),
            updater: updates::updater(),
            mqtt: mqtt::client(),
            ws: &ws::STATE,
        },
        &Esp,
        EspBoard { wifi },
    )
}

impl Board for EspBoard {
    type Confirm = crate::leds::ConfirmButton;
    type Sink = FlashSink;
    type Bus = ws::FirmwareBus;

    fn bus(&self) -> &ws::FirmwareBus {
        &ws::FirmwareBus
    }

    fn identity(&self) -> (&str, &str) {
        (crate::FULL_VERSION, board::NAME)
    }

    fn activity(&self) {
        crate::leds::network_activity();
    }

    fn info(&self) -> BoardInfo<'_> {
        let (bus, arbitration) = bus::stats();
        let (image_size, slot_size) = crate::image_and_slot_size();
        let free_heap = esp_alloc::HEAP.free();
        BoardInfo {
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
            secure_boot: crate::secure_boot::state(),
            chip_signed: crate::image::chip_signed(),
            boot_id: boot_id(),
            ip: self.wifi.ip(),
            rssi: self.wifi.rssi(),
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
            bus,
            losses: bus::losses(),
            arbitration,
            log_port: netlog::PORT,
            rollback: crate::rollback::status(),
        }
    }

    fn ssid(&self) -> Option<String> {
        wifi::ssid()
    }

    async fn save_wifi(&self, ssid: &str, password: &str) -> Result<(), &'static str> {
        wifi::save(ssid, password).await
    }

    async fn forget_wifi(&self) -> Result<(), &'static str> {
        wifi::forget().await
    }

    async fn factory_reset(&self, keep_wifi: bool) -> Result<(), &'static str> {
        crate::factory::reset(keep_wifi).await.map(|_| ())
    }

    async fn restart(&self) -> ! {
        crate::leds::restart().await
    }

    fn trial_remaining(&self) -> Option<u64> {
        rollback::trial_remaining()
    }

    async fn dismiss_rollback(&self) {
        rollback::dismiss().await;
    }

    fn rolled_back(&self) -> Option<u64> {
        rollback::rolled_back_build()
    }

    fn migrating(&self) -> bool {
        crate::migrate::busy()
    }

    fn confirm(&self, what: &'static str) -> crate::leds::ConfirmButton {
        crate::leds::ConfirmButton { what }
    }

    fn file(&self, path: &str) -> Option<&'static server::File> {
        ui::file(path)
    }

    fn open_sink(&self) -> Option<FlashSink> {
        FlashSink::open()
            .map_err(|e| warn!("updates: OTA init failed: {e:?}"))
            .ok()
    }

    fn running<'a>(
        &'a self,
        trusted: &'a [[u8; 32]],
        secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a> {
        running_firmware(secure_boot, trusted)
    }

    fn secure_boot(&self) -> Option<SecureBootState> {
        crate::secure_boot::enforced()
    }

    fn heap_free(&self) -> usize {
        esp_alloc::HEAP.free()
    }
}

impl<'a> BoardConn<Conn<'a>> for EspBoard {
    async fn write_log(&self, conn: &mut Conn<'a>) -> Result<(), embassy_net::tcp::Error> {
        netlog::dump(&mut conn.0).await
    }

    async fn firmware_upload(
        &self,
        conn: &mut Conn<'a>,
        params: Option<OtaParams>,
        initial: &[u8],
    ) {
        update(&mut conn.0, params, initial).await;
    }

    #[cfg(feature = "test-hang")]
    async fn test_hang(&self, conn: &mut Conn<'a>) -> bool {
        info!("test hook: blocking the executor, the watchdog must reset the chip");
        let _ = server::respond_json(conn, "200 OK", r#"{"ok":true,"hang":true}"#).await;
        let _ = conn.0.flush().await;
        Timer::after_millis(200).await;
        crate::watchdog::hang();
    }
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

/// Random number of this boot, drawn at the first status.
fn boot_id() -> u64 {
    use core::cell::Cell;
    use openebus_device::hal::Random;
    static ID: critical_section::Mutex<Cell<u64>> = critical_section::Mutex::new(Cell::new(0));
    let id = critical_section::with(|cs| ID.borrow(cs).get());
    if id != 0 {
        return id;
    }
    let bytes = crate::hal::Esp.random16();
    let new = u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]) | 1;
    critical_section::with(|cs| {
        let cell = ID.borrow(cs);
        if cell.get() == 0 {
            cell.set(new);
        }
        cell.get()
    })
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
