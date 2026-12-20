//! HTTP server for normal operation (port 80): accepts connections and
//! serves each with [`openebus_device::server`] (routes, password, answers),
//! which reaches the adapter through [`Firmware`], its [`Platform`].
//! Kept here: what needs the hardware (the firmware upload into flash, the
//! WebSocket clients, the log, the status of the chip).

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Instant, Timer, with_deadline, with_timeout};
use embedded_io_async::{ErrorType, Read, Write};
use embedded_storage::{ReadStorage, Storage};
use esp_hal_wifimanager::WifiManager;
use log::{info, warn};
use openebus_api::{Config, ConfigUpdate, ErrorCode};
use openebus_device::defs::InstallOutcome;
use openebus_device::mqtt::{MqttSettingsError, MqttSettingsUpdate, MqttStatus};
use openebus_device::ota::{self, OtaOutcome, OtaParams, OtaSink, Running};
use openebus_device::ownerkeys::{OwnerKey, OwnerKeyError};
use openebus_device::secureboot::SecureBootState;
use openebus_device::server::{
    self, ButtonLoginError, Connection, PasswordError, PasswordOp, Platform, RequestError,
    SaveError, respond,
};
use openebus_device::session;
use openebus_device::status::StatusInfo;
use openebus_device::updates::{SettingsUpdate, UpdatesStatus};
use openebus_device::values::{DeviceSetting, DevicesError};
use openebus_image::SECTOR_SIZE;

use crate::{auth, board, bus, config, mqtt, netlog, rollback, ui, updates, values, wifi, ws};

/// Number of HTTP workers (each serves one connection at a time; a WebSocket
/// client occupies one for as long as it is connected).
pub const WORKERS: usize = bus::MAX_CLIENTS;

/// Serves one HTTP connection at a time.
#[embassy_executor::task(pool_size = WORKERS)]
pub async fn server(stack: Stack<'static>, wifi: &'static WifiManager) {
    let mut rx_buffer = [0u8; 4096];
    let mut tx_buffer = [0u8; 1024];
    let firmware = Firmware { wifi };
    loop {
        let mut conn = Conn(TcpSocket::new(stack, &mut rx_buffer, &mut tx_buffer));
        conn.0.set_timeout(Some(Duration::from_secs(20)));
        if conn.0.accept(80).await.is_err() {
            continue;
        }
        server::handle(&mut conn, &firmware).await;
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

/// The adapter, as the HTTP server sees it.
pub struct Firmware {
    wifi: &'static WifiManager,
}

impl<'a> Platform<Conn<'a>> for Firmware {
    type Caller = auth::Caller;
    type Confirm = crate::leds::ConfirmButton;

    fn now_ms(&self) -> u64 {
        Instant::now().as_millis()
    }

    fn activity(&self) {
        crate::leds::network_activity();
    }

    async fn caller(&self, authorization: Option<&str>, cookie: Option<&str>) -> auth::Caller {
        auth::caller(authorization, cookie).await
    }

    fn password_set(&self) -> bool {
        auth::password_set()
    }

    fn allow_plain(&self) -> bool {
        auth::allow_plain()
    }

    fn challenge_json(&self) -> Option<String> {
        auth::challenge().map(|c| serde_json::to_string(&c).unwrap_or_default())
    }

    async fn check_proof(&self, nonce: &str, proof: &str) -> bool {
        auth::check_proof(nonce, proof).await
    }

    async fn check_plain(&self, password: &str) -> bool {
        auth::check_plain(password).await
    }

    fn new_session(&self) -> session::Id {
        auth::new_session()
    }

    fn start_button_login(&self) -> Result<session::Id, ButtonLoginError> {
        auth::start_button().map_err(|e| match e {
            auth::ButtonError::NoPassword => ButtonLoginError::NoPassword,
            auth::ButtonError::NoButton => ButtonLoginError::NoButton,
            auth::ButtonError::Busy(busy) => ButtonLoginError::Busy {
                remaining_ms: busy.remaining_ms,
            },
        })
    }

    fn button_pending_ms(&self) -> Option<u64> {
        auth::button_pending_ms()
    }

    fn logout(&self, id: &session::Id) {
        auth::logout(id);
    }

    async fn set_password(
        &self,
        op: PasswordOp,
        caller: &auth::Caller,
    ) -> Result<(), PasswordError> {
        auth::set_password(op, caller).await
    }

    async fn set_allow_plain(&self, allow: bool) -> Result<(), PasswordError> {
        auth::set_allow_plain(allow).await
    }

    fn with_status<R>(&self, f: impl FnOnce(&StatusInfo<'_>) -> R) -> R {
        let secure_boot = crate::secure_boot::state();
        crate::trust::with_keys(|ids, names| f(&status_info(self.wifi, &secure_boot, ids, names)))
    }

    fn ssid(&self) -> Option<String> {
        wifi::ssid()
    }

    async fn write_log(&self, conn: &mut Conn<'a>) -> Result<(), embassy_net::tcp::Error> {
        netlog::dump(&mut conn.0).await
    }

    fn file(&self, path: &str) -> Option<&'static server::File> {
        ui::file(path)
    }

    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        config::update(update).await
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

    fn trial_remaining(&self) -> Option<u64> {
        rollback::trial_remaining()
    }

    async fn dismiss_rollback(&self) {
        rollback::dismiss().await;
    }

    async fn restart(&self) -> ! {
        wifi::restart_after(200).await
    }

    fn owner_keys(&self) -> Vec<(usize, OwnerKey)> {
        crate::trust::owner_keys()
    }

    fn builtin_key_names(&self) -> &'static [&'static str] {
        &crate::image::TRUSTED_KEY_NAMES
    }

    fn check_owner_key(&self, id: &[u8; 32], name: &str) -> Result<(), OwnerKeyError> {
        crate::trust::check_add(id, name).map(|_| ())
    }

    async fn add_owner_key(&self, id: [u8; 32], name: &str) -> Result<usize, String> {
        crate::trust::add(id, name).await
    }

    async fn remove_owner_key(&self, slot: usize) -> Result<(), String> {
        crate::trust::remove(slot).await.map(|_| ())
    }

    fn confirm(&self, what: &'static str) -> crate::leds::ConfirmButton {
        crate::leds::ConfirmButton { what }
    }

    fn button_waiting_ms(&self) -> Option<u64> {
        crate::leds::confirm_waiting_ms()
    }

    fn updates(&self) -> UpdatesStatus {
        updates::status()
    }

    async fn set_updates(&self, update: &SettingsUpdate) -> Result<UpdatesStatus, String> {
        updates::set_settings(update).await
    }

    async fn check_updates(&self) -> Result<UpdatesStatus, RequestError> {
        updates::check_now().await
    }

    fn install_update(&self) -> Result<(), RequestError> {
        updates::install_now()
    }

    fn values_head_json(&self, language: &str) -> String {
        values::head_json(language)
    }

    fn value_json(&self, index: usize, language: &str) -> Option<String> {
        values::value_json(index, language)
    }

    fn devices(&self) -> Vec<DeviceSetting> {
        values::settings()
    }

    async fn set_devices(&self, devices: &[DeviceSetting]) -> Result<(), SaveError<DevicesError>> {
        values::set(devices).await.map_err(|e| match e {
            values::SetError::Invalid(e) => SaveError::Invalid(e),
            values::SetError::Storage => SaveError::Storage,
        })
    }

    fn catalog_stale(&self) -> bool {
        crate::defs::catalog_stale()
    }

    async fn fetch_catalog(&self) -> Result<(), RequestError> {
        updates::catalog_now().await
    }

    fn library_json(&self) -> String {
        crate::defs::library_json()
    }

    fn definitions_json(&self) -> String {
        crate::defs::status_json()
    }

    async fn install_definition(&self, file: &[u8]) -> Result<InstallOutcome, String> {
        crate::defs::install(file, crate::defs::Source::Upload).await
    }

    fn download_definitions(&self, types: Vec<String>) -> Result<(), RequestError> {
        updates::definitions_now(types)
    }

    fn remove_definition(&self, name: &str) -> Result<(), String> {
        crate::defs::remove(name)
    }

    fn mqtt(&self) -> MqttStatus {
        mqtt::status()
    }

    async fn set_mqtt(
        &self,
        update: &MqttSettingsUpdate,
    ) -> Result<MqttStatus, SaveError<MqttSettingsError>> {
        mqtt::set(update).await.map_err(|e| match e {
            mqtt::SetError::Invalid(e) => SaveError::Invalid(e),
            mqtt::SetError::Storage => SaveError::Storage,
        })
    }

    async fn firmware_upload(
        &self,
        conn: &mut Conn<'a>,
        params: Option<OtaParams>,
        initial: &[u8],
    ) {
        update(&mut conn.0, params, initial).await;
    }

    async fn websocket(
        &self,
        conn: &mut Conn<'a>,
        key: &str,
        basic: bool,
        session: Option<session::Id>,
    ) {
        openebus_device::ws::serve(
            &ws::STATE,
            self,
            &ws::FirmwareBus,
            conn,
            key,
            basic,
            session,
        )
        .await;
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
        boot_id: boot_id(),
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
