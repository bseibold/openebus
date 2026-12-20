//! [`Device`]: the HTTP server's [`Platform`], once for every device.
//!
//! The layers: [`server`](crate::server) (routes, answers) asks the [`Platform`]; the
//! [`Device`] answers with the device's state ([`Parts`]: settings, login,
//! keys, definitions, values, updates, MQTT, WebSocket sessions) on the
//! [`hal`](crate::hal); what differs between the adapter and the simulator
//! (identity and statistics for the status, WiFi, restart, the firmware
//! slot, the button, the rollback trial, the log, the web interface) is the
//! [`Board`]. The [`Device`] also is the WebSocket sessions' [`ws::Host`]
//! and the updater's [`updates::Host`].

use alloc::string::String;
use alloc::vec::Vec;
use core::net::Ipv4Addr;

use openebus_api::auth::Challenge;
use openebus_api::{Config, ConfigUpdate, ErrorCode};

use crate::auth::{ButtonError, Caller, Login};
use crate::config::Settings;
use crate::defs::{self, InstallOutcome, Source};
use crate::driver::DriverStats;
use crate::hal::Hal;
use crate::mqtt::{self, MqttSettingsError, MqttSettingsUpdate, MqttStatus};
use crate::ota::{Confirm, OtaParams, OtaSink, Running};
use crate::ownerkeys::{self, OwnerKey, OwnerKeyError};
use crate::rollback::RollbackStatus;
use crate::secureboot::SecureBootState;
use crate::selfcheck::SignatureStatus;
use crate::server::{
    ButtonLoginError, Connection, File, PasswordError, PasswordOp, Platform, RequestError,
    SaveError,
};
use crate::session;
use crate::status::{Losses, StatusInfo};
use crate::timing::ArbitrationStats;
use crate::updates::{self, Ctx, SettingsUpdate, Updater, UpdatesStatus};
use crate::values::{self, DeviceSetting, DevicesError};
use crate::ws;

/// The device's state: where the logic lives (`Settings`, `Login`, ...).
/// Const-constructed in statics on the adapter, in the boot's state in the
/// simulator.
#[derive(Clone, Copy)]
pub struct Parts<'a> {
    pub settings: &'a Settings,
    pub login: &'a Login,
    pub owners: &'a ownerkeys::Store,
    pub defs: &'a defs::Store,
    pub values: &'a values::Store,
    pub updater: &'a Updater,
    pub mqtt: &'a mqtt::Client,
    pub ws: &'a ws::State,
}

/// What the status shows that only the device knows.
pub struct BoardInfo<'a> {
    pub version: &'a str,
    pub commit: &'a str,
    pub build: &'a str,
    pub board: &'a str,
    pub board_id: &'a str,
    pub channel: &'a str,
    pub dirty: bool,
    pub build_time: u64,
    pub secure_version: u32,
    pub signature: SignatureStatus,
    pub secure_boot: SecureBootState,
    pub chip_signed: Option<bool>,
    pub boot_id: u64,
    pub ip: Ipv4Addr,
    pub rssi: Option<i8>,
    pub free_heap: usize,
    pub heap_total: usize,
    pub heap_peak: usize,
    pub stack_total: usize,
    pub stack_peak: usize,
    pub ram_total: usize,
    pub image_size: Option<u32>,
    pub slot_size: Option<u32>,
    pub flash_size: usize,
    pub tx_rest_ok: Option<bool>,
    pub bus: DriverStats,
    pub losses: Losses,
    pub arbitration: ArbitrationStats,
    pub log_port: u16,
    pub rollback: RollbackStatus,
}

/// What differs between the devices (the adapter, the simulator).
#[allow(async_fn_in_trait)]
pub trait Board {
    /// The button, claimed for one confirmation.
    type Confirm: Confirm;
    /// The inactive app slot an update is written to.
    type Sink: OtaSink;
    /// The eBUS as the WebSocket sessions see it.
    type Bus: ws::Bus;

    fn bus(&self) -> &Self::Bus;
    /// Firmware version and board name, for the WebSocket greeting.
    fn identity(&self) -> (&str, &str);
    /// A request or message arrived (the network LED).
    fn activity(&self) {}
    /// Identity, build, signature, memory and bus statistics.
    fn info(&self) -> BoardInfo<'_>;
    /// The saved WiFi network.
    fn ssid(&self) -> Option<String>;
    async fn save_wifi(&self, ssid: &str, password: &str) -> Result<(), &'static str>;
    async fn forget_wifi(&self) -> Result<(), &'static str>;
    /// What a factory reset does besides the device's own settings (the
    /// caller restarts afterwards).
    async fn factory_reset(&self, keep_wifi: bool) -> Result<(), &'static str>;
    /// Restarts the adapter now.
    async fn restart(&self) -> !;
    /// Seconds a new firmware still runs on trial.
    fn trial_remaining(&self) -> Option<u64>;
    async fn dismiss_rollback(&self);
    /// The build time of the firmware that was rolled back last.
    fn rolled_back(&self) -> Option<u64>;
    /// The partition table is being migrated: nothing may be written.
    fn migrating(&self) -> bool;
    /// The button, for `what`.
    fn confirm(&self, what: &'static str) -> Self::Confirm;
    /// A button login was started (the simulator presses by itself).
    fn button_login_started(&self) {}
    /// A file of the web interface (`index.html`, `assets/..`).
    fn file(&self, path: &str) -> Option<&'static File>;

    // --- what the updates need ---
    /// The sink writing to the inactive slot; `None` if it cannot be opened.
    fn open_sink(&self) -> Option<Self::Sink>;
    /// The running firmware as the reference for an update.
    fn running<'a>(
        &'a self,
        trusted: &'a [[u8; 32]],
        secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a>;
    /// The Secure Boot state, if the chip enforces it.
    fn secure_boot(&self) -> Option<SecureBootState>;
    fn heap_free(&self) -> usize;
}

/// What differs between the devices in how they serve a connection.
#[allow(async_fn_in_trait)]
pub trait BoardConn<C: Connection>: Board {
    /// Writes the buffered log.
    async fn write_log(&self, conn: &mut C) -> Result<(), C::Error>;
    /// `POST /update`: receives and installs the firmware (answers itself).
    async fn firmware_upload(&self, conn: &mut C, params: Option<OtaParams>, initial: &[u8]);
    /// `POST /api/test/hang`: `false` where there is no such hook.
    async fn test_hang(&self, _conn: &mut C) -> bool {
        false
    }
}

/// The device as the HTTP server, the WebSocket sessions and the updater
/// see it.
pub struct Device<'a, H, D> {
    pub parts: Parts<'a>,
    pub hal: &'a H,
    pub board: D,
}

impl<'a, H, D> Device<'a, H, D> {
    pub const fn new(parts: Parts<'a>, hal: &'a H, board: D) -> Self {
        Self { parts, hal, board }
    }
}

impl<'a, H: Hal, D: Board> Device<'a, H, D> {
    /// What the updater works with: this device is its host.
    pub fn ctx(&self) -> Ctx<'_, H, Self> {
        Ctx {
            hal: self.hal,
            host: self,
            defs: self.parts.defs,
            values: self.parts.values,
            owners: self.parts.owners,
        }
    }
}

impl<H: Hal, D: Board> updates::Host for Device<'_, H, D> {
    type Sink = D::Sink;

    fn open_sink(&self) -> Option<D::Sink> {
        self.board.open_sink()
    }

    fn running<'a>(
        &'a self,
        trusted: &'a [[u8; 32]],
        secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a> {
        self.board.running(trusted, secure_boot)
    }

    fn secure_boot(&self) -> Option<SecureBootState> {
        self.board.secure_boot()
    }

    fn rolled_back(&self) -> Option<u64> {
        self.board.rolled_back()
    }

    fn trial_remaining(&self) -> Option<u64> {
        self.board.trial_remaining()
    }

    fn migrating(&self) -> bool {
        self.board.migrating()
    }

    fn last_client_send_secs(&self) -> Option<u64> {
        self.parts.ws.last_client_send_secs()
    }

    fn heap_free(&self) -> usize {
        self.board.heap_free()
    }

    async fn restart(&self) {
        self.board.restart().await
    }
}

impl<H: Hal, D: Board> ws::Host for Device<'_, H, D> {
    fn identity(&self) -> (&str, &str) {
        self.board.identity()
    }

    fn activity(&self) {
        self.board.activity();
    }

    fn now_ms(&self) -> u64 {
        self.hal.now_ms()
    }

    async fn sleep_ms(&self, ms: u64) {
        self.hal.sleep_ms(ms).await;
    }

    fn config(&self) -> Config {
        self.parts.settings.get()
    }

    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        self.parts.settings.update(self.hal, update).await
    }

    fn password_set(&self) -> bool {
        self.parts.login.password_set()
    }

    fn session_active(&self, id: &session::Id) -> bool {
        self.parts.login.session_active(self.hal, id)
    }

    fn challenge(&self) -> Option<Challenge> {
        self.parts.login.challenge(self.hal)
    }

    async fn check_plain(&self, password: &str) -> bool {
        self.parts.login.check_plain(self.hal, password).await
    }

    async fn check_proof(&self, nonce: &str, proof: &str) -> bool {
        self.parts.login.check_proof(self.hal, nonce, proof).await
    }
}

impl<C: Connection, H: Hal, D: BoardConn<C>> Platform<C> for Device<'_, H, D> {
    type Caller = Caller;
    type Confirm = D::Confirm;

    fn now_ms(&self) -> u64 {
        self.hal.now_ms()
    }

    fn activity(&self) {
        self.board.activity();
    }

    // --- login ---
    async fn caller(&self, authorization: Option<&str>, cookie: Option<&str>) -> Caller {
        self.parts
            .login
            .caller(self.hal, authorization, cookie)
            .await
    }

    fn password_set(&self) -> bool {
        self.parts.login.password_set()
    }

    fn allow_plain(&self) -> bool {
        self.parts.login.allow_plain()
    }

    fn challenge_json(&self) -> Option<String> {
        self.parts
            .login
            .challenge(self.hal)
            .map(|c| serde_json::to_string(&c).unwrap_or_default())
    }

    async fn check_proof(&self, nonce: &str, proof: &str) -> bool {
        self.parts.login.check_proof(self.hal, nonce, proof).await
    }

    async fn check_plain(&self, password: &str) -> bool {
        self.parts.login.check_plain(self.hal, password).await
    }

    fn new_session(&self) -> session::Id {
        self.parts.login.new_session(self.hal)
    }

    fn start_button_login(&self) -> Result<session::Id, ButtonLoginError> {
        let id = self
            .parts
            .login
            .start_button(self.hal)
            .map_err(|e| match e {
                ButtonError::NoPassword => ButtonLoginError::NoPassword,
                ButtonError::NoButton => ButtonLoginError::NoButton,
                ButtonError::Busy(busy) => ButtonLoginError::Busy {
                    remaining_ms: busy.remaining_ms,
                },
            })?;
        self.board.button_login_started();
        Ok(id)
    }

    fn button_pending_ms(&self) -> Option<u64> {
        self.parts.login.button_pending_ms(self.hal)
    }

    fn logout(&self, id: &session::Id) {
        self.parts.login.logout(id);
    }

    async fn set_password(&self, op: PasswordOp, caller: &Caller) -> Result<(), PasswordError> {
        self.parts.login.set_password(self.hal, op, caller).await
    }

    async fn set_allow_plain(&self, allow: bool) -> Result<(), PasswordError> {
        self.parts.login.set_allow_plain(self.hal, allow).await
    }

    // --- status ---
    fn with_status<R>(&self, f: impl FnOnce(&StatusInfo<'_>) -> R) -> R {
        let b = self.board.info();
        self.parts.owners.with_keys(|trusted_keys, trusted_names| {
            let info = StatusInfo {
                version: b.version,
                commit: b.commit,
                build: b.build,
                board: b.board,
                board_id: b.board_id,
                channel: b.channel,
                dirty: b.dirty,
                build_time: b.build_time,
                secure_version: b.secure_version,
                signature: b.signature,
                trusted_names,
                trusted_keys,
                secure_boot: &b.secure_boot,
                chip_signed: b.chip_signed,
                uptime_secs: self.hal_now_ms() / 1000,
                boot_id: b.boot_id,
                ip: b.ip,
                rssi: b.rssi,
                free_heap: b.free_heap,
                heap_total: b.heap_total,
                heap_peak: b.heap_peak,
                stack_total: b.stack_total,
                stack_peak: b.stack_peak,
                ram_total: b.ram_total,
                image_size: b.image_size,
                slot_size: b.slot_size,
                flash_size: b.flash_size,
                tx_rest_ok: b.tx_rest_ok,
                config: self.parts.settings.get(),
                bus: b.bus,
                losses: b.losses,
                arbitration: b.arbitration,
                log_port: b.log_port,
                updates: self.parts.updater.status(),
                rollback: b.rollback,
            };
            f(&info)
        })
    }

    fn ssid(&self) -> Option<String> {
        self.board.ssid()
    }

    async fn write_log(&self, conn: &mut C) -> Result<(), C::Error> {
        self.board.write_log(conn).await
    }

    fn file(&self, path: &str) -> Option<&'static File> {
        self.board.file(path)
    }

    // --- settings ---
    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        self.parts.settings.update(self.hal, update).await
    }

    async fn save_wifi(&self, ssid: &str, password: &str) -> Result<(), &'static str> {
        self.board.save_wifi(ssid, password).await
    }

    async fn forget_wifi(&self) -> Result<(), &'static str> {
        self.board.forget_wifi().await
    }

    async fn factory_reset(&self, keep_wifi: bool) -> Result<(), &'static str> {
        self.board.factory_reset(keep_wifi).await
    }

    fn trial_remaining(&self) -> Option<u64> {
        self.board.trial_remaining()
    }

    async fn dismiss_rollback(&self) {
        self.board.dismiss_rollback().await;
    }

    /// The answer has time to leave before the restart.
    async fn restart(&self) -> ! {
        self.hal.sleep_ms(RESTART_DELAY_MS).await;
        self.board.restart().await
    }

    // --- owner keys ---
    fn owner_keys(&self) -> Vec<(usize, OwnerKey)> {
        self.parts.owners.owner_keys()
    }

    fn builtin_key_names(&self) -> &'static [&'static str] {
        self.parts.owners.builtin_names()
    }

    fn check_owner_key(&self, id: &[u8; 32], name: &str) -> Result<(), OwnerKeyError> {
        self.parts.owners.check_add(id, name).map(|_| ())
    }

    async fn add_owner_key(&self, id: [u8; 32], name: &str) -> Result<usize, String> {
        self.parts.owners.add(self.hal, id, name).await
    }

    async fn remove_owner_key(&self, slot: usize) -> Result<(), String> {
        self.parts.owners.remove(self.hal, slot).await.map(|_| ())
    }

    fn confirm(&self, what: &'static str) -> D::Confirm {
        self.board.confirm(what)
    }

    fn button_waiting_ms(&self) -> Option<u64> {
        self.hal.confirm_waiting_ms()
    }

    // --- automatic updates ---
    fn updates(&self) -> UpdatesStatus {
        self.parts.updater.status()
    }

    async fn set_updates(&self, update: &SettingsUpdate) -> Result<UpdatesStatus, String> {
        self.parts.updater.set_settings(self.hal, update).await
    }

    async fn check_updates(&self) -> Result<UpdatesStatus, RequestError> {
        self.parts.updater.check_now(self.hal).await
    }

    fn install_update(&self) -> Result<(), RequestError> {
        self.parts.updater.install_now(self)
    }

    // --- values and device definitions ---
    fn values_head_json(&self, language: &str) -> String {
        self.parts.values.head_json(self.parts.defs, language)
    }

    fn value_json(&self, index: usize, language: &str) -> Option<String> {
        self.parts
            .values
            .value_json(self.hal, self.parts.defs, index, language)
    }

    fn devices(&self) -> Vec<DeviceSetting> {
        self.parts.values.settings()
    }

    async fn set_devices(&self, devices: &[DeviceSetting]) -> Result<(), SaveError<DevicesError>> {
        self.parts
            .values
            .set(self.hal, self.parts.defs, devices)
            .await
            .map_err(|e| match e {
                values::SetError::Invalid(e) => SaveError::Invalid(e),
                values::SetError::Storage => SaveError::Storage,
            })?;
        // fetches the types that are not installed yet
        self.parts
            .updater
            .request_missing(self.parts.defs, self.parts.values);
        Ok(())
    }

    fn catalog_stale(&self) -> bool {
        self.parts.defs.catalog_stale(self.hal)
    }

    async fn fetch_catalog(&self) -> Result<(), RequestError> {
        self.parts.updater.catalog_now(self.hal).await
    }

    fn library_json(&self) -> String {
        self.parts.defs.library_json()
    }

    fn definitions_json(&self) -> String {
        self.parts
            .defs
            .status_json(self.hal, self.parts.values.missing_types(self.parts.defs))
    }

    async fn install_definition(&self, file: &[u8]) -> Result<InstallOutcome, String> {
        let trusted = self.parts.owners.definitions_keys();
        let outcome = self
            .parts
            .defs
            .install(self.hal, &trusted, file, Source::Upload, || {
                if self.board.migrating() {
                    return Err("the partition table is being migrated, try again later".into());
                }
                Ok(())
            })
            .await?;
        if matches!(outcome, InstallOutcome::Installed { .. }) {
            self.parts.values.library_changed(self.parts.defs);
        }
        Ok(outcome)
    }

    fn download_definitions(&self, types: Vec<String>) -> Result<(), RequestError> {
        self.parts.updater.definitions_now(types)
    }

    fn remove_definition(&self, name: &str) -> Result<(), String> {
        self.parts.defs.remove(self.hal, name)?;
        self.parts.values.library_changed(self.parts.defs);
        Ok(())
    }

    // --- MQTT ---
    fn mqtt(&self) -> MqttStatus {
        self.parts.mqtt.status(self.hal)
    }

    async fn set_mqtt(
        &self,
        update: &MqttSettingsUpdate,
    ) -> Result<MqttStatus, SaveError<MqttSettingsError>> {
        self.parts
            .mqtt
            .set(self.hal, update)
            .await
            .map_err(|e| match e {
                mqtt::SetError::Invalid(e) => SaveError::Invalid(e),
                mqtt::SetError::Storage => SaveError::Storage,
            })
    }

    // --- connections that stay ---
    async fn firmware_upload(&self, conn: &mut C, params: Option<OtaParams>, initial: &[u8]) {
        self.board.firmware_upload(conn, params, initial).await;
    }

    async fn websocket(&self, conn: &mut C, key: &str, basic: bool, session: Option<session::Id>) {
        ws::serve(
            self.parts.ws,
            self,
            self.board.bus(),
            conn,
            key,
            basic,
            session,
        )
        .await;
    }

    async fn test_hang(&self, conn: &mut C) -> bool {
        self.board.test_hang(conn).await
    }
}

/// Time for the answer of a request that restarts the adapter to leave.
const RESTART_DELAY_MS: u64 = 200;

impl<H: Hal, D> Device<'_, H, D> {
    fn hal_now_ms(&self) -> u64 {
        self.hal.now_ms()
    }
}

#[cfg(test)]
#[path = "device_tests.rs"]
mod tests;
