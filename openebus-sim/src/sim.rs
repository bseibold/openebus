//! [`Sim`]: one boot of the simulated adapter, the server's [`Platform`].
//!
//! Real, with the device crate's own logic on a [`SimHal`]: login, password
//! and sessions, settings, owner keys (and the button that confirms them),
//! the status. Everything else is a stub, marked `// sim: not simulated yet`.
//!
//! The button: a confirmation (a new owner key) or a button login waits for
//! a press, as on the adapter ([`Inner::press`], the test hook
//! `Handle::press_button`). With [`crate::Options::auto_button`] the
//! simulated owner presses by itself: at once for a confirmation, shortly
//! after the request for a button login.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use embedded_io_async::Write;
use openebus_api::{Config, ConfigUpdate, ErrorCode};
use openebus_device::auth::{ButtonError, Caller, Login};
use openebus_device::config::Settings;
use openebus_device::defs::InstallOutcome;
use openebus_device::hal::{Button, Clock};
use openebus_device::mqtt::{
    MqttSettings, MqttSettingsError, MqttSettingsUpdate, MqttState, MqttStatus,
};
use openebus_device::ota::{Confirm, OtaError, OtaParams};
use openebus_device::ownerkeys::{OwnerKey, OwnerKeyError, Store};
use openebus_device::secureboot::SecureBootState;
use openebus_device::selfcheck::SignatureStatus;
use openebus_device::server::{
    ButtonLoginError, PasswordError, PasswordOp, Platform, RequestError, SaveError,
};
use openebus_device::session;
use openebus_device::status::StatusInfo;
use openebus_device::updates::{SettingsUpdate, UpdatesStatus};
use openebus_device::values::{DeviceSetting, DevicesError};
use tokio::sync::Notify;

use crate::conn::SimConn;
use crate::hal::SimHal;
use crate::ui::Files;

/// How long a confirmation waits for the press (as on the adapter).
const CONFIRM_MS: u64 = 60_000;
/// Delay of the automatic press of a button login.
const AUTO_LOGIN_PRESS: Duration = Duration::from_millis(300);

const NOT_YET: &str = "not in the simulator yet";

/// The state of one boot; shared by the connection tasks.
pub struct Inner {
    pub(crate) hal: SimHal,
    settings: Settings,
    login: Login,
    owners: Store,
    files: Rc<Files>,
    auto_button: bool,
    /// A press confirmed the waiting confirmation.
    pressed: Cell<bool>,
    press: Notify,
    /// `restart()` was called.
    pub(crate) restart: Notify,
}

impl Inner {
    /// A short press of the button: confirms what waits for it, else a
    /// pending button login.
    pub fn press(&self) {
        if self.hal.confirm_waiting_ms().is_some() {
            self.pressed.set(true);
            self.press.notify_one();
        } else {
            self.login.press(&self.hal);
        }
    }
}

/// One boot of the simulated adapter.
#[derive(Clone)]
pub struct Sim(pub(crate) Rc<Inner>);

impl Sim {
    /// Boots: fresh state loaded from the storage in `hal`.
    pub(crate) async fn boot(hal: SimHal, files: Rc<Files>, auto_button: bool) -> Self {
        let inner = Inner {
            hal,
            settings: Settings::new(),
            login: Login::new(),
            owners: Store::new(&[], &[], &[]),
            files,
            auto_button,
            pressed: Cell::new(false),
            press: Notify::new(),
            restart: Notify::new(),
        };
        inner.settings.load(&inner.hal).await;
        inner.login.load(&inner.hal).await;
        inner.owners.load(&inner.hal).await;
        Sim(Rc::new(inner))
    }
}

/// The button, claimed for one confirmation.
pub struct SimConfirm {
    inner: Rc<Inner>,
    what: &'static str,
}

impl Confirm for SimConfirm {
    fn claim(&mut self) -> Result<(), OtaError> {
        let inner = &self.inner;
        if inner.login.button_pending_ms(&inner.hal).is_some()
            || inner.hal.confirm_waiting_ms().is_some()
        {
            log::warn!("the button is waiting for something else: {}", self.what);
            return Err(OtaError::ButtonBusy);
        }
        inner.pressed.set(false);
        inner.hal.set_confirm_waiting(Some(CONFIRM_MS));
        Ok(())
    }

    async fn wait(self) -> Result<(), OtaError> {
        let inner = &self.inner;
        let pressed = if inner.auto_button {
            true
        } else {
            log::warn!("press the button (simulated) to {}", self.what);
            let wait = async {
                while !inner.pressed.get() {
                    inner.press.notified().await;
                }
            };
            tokio::time::timeout(Duration::from_millis(CONFIRM_MS), wait)
                .await
                .is_ok()
        };
        inner.hal.set_confirm_waiting(None);
        if pressed {
            Ok(())
        } else {
            Err(OtaError::NotConfirmed)
        }
    }
}

impl Platform<SimConn> for Sim {
    type Caller = Caller;
    type Confirm = SimConfirm;

    fn now_ms(&self) -> u64 {
        self.0.hal.now_ms()
    }

    // --- login (real) ---
    async fn caller(&self, authorization: Option<&str>, cookie: Option<&str>) -> Caller {
        self.0
            .login
            .caller(&self.0.hal, authorization, cookie)
            .await
    }

    fn password_set(&self) -> bool {
        self.0.login.password_set()
    }

    fn allow_plain(&self) -> bool {
        self.0.login.allow_plain()
    }

    fn challenge_json(&self) -> Option<String> {
        self.0
            .login
            .challenge(&self.0.hal)
            .map(|c| serde_json::to_string(&c).unwrap_or_default())
    }

    async fn check_proof(&self, nonce: &str, proof: &str) -> bool {
        self.0.login.check_proof(&self.0.hal, nonce, proof).await
    }

    async fn check_plain(&self, password: &str) -> bool {
        self.0.login.check_plain(&self.0.hal, password).await
    }

    fn new_session(&self) -> session::Id {
        self.0.login.new_session(&self.0.hal)
    }

    fn start_button_login(&self) -> Result<session::Id, ButtonLoginError> {
        let id = self
            .0
            .login
            .start_button(&self.0.hal)
            .map_err(|e| match e {
                ButtonError::NoPassword => ButtonLoginError::NoPassword,
                ButtonError::NoButton => ButtonLoginError::NoButton,
                ButtonError::Busy(busy) => ButtonLoginError::Busy {
                    remaining_ms: busy.remaining_ms,
                },
            })?;
        if self.0.auto_button {
            let inner = self.0.clone();
            tokio::task::spawn_local(async move {
                tokio::time::sleep(AUTO_LOGIN_PRESS).await;
                inner.press();
            });
        }
        Ok(id)
    }

    fn button_pending_ms(&self) -> Option<u64> {
        self.0.login.button_pending_ms(&self.0.hal)
    }

    fn logout(&self, id: &session::Id) {
        self.0.login.logout(id);
    }

    async fn set_password(&self, op: PasswordOp, caller: &Caller) -> Result<(), PasswordError> {
        self.0.login.set_password(&self.0.hal, op, caller).await
    }

    async fn set_allow_plain(&self, allow: bool) -> Result<(), PasswordError> {
        self.0.login.set_allow_plain(&self.0.hal, allow).await
    }

    // --- status ---
    fn with_status<R>(&self, f: impl FnOnce(&StatusInfo<'_>) -> R) -> R {
        let secure_boot = SecureBootState::off();
        let info = StatusInfo {
            version: env!("CARGO_PKG_VERSION"),
            commit: "sim",
            build: "sim",
            board: "sim",
            board_id: "sim",
            channel: "dev",
            dirty: false,
            build_time: 0,
            secure_version: 0,
            signature: SignatureStatus::Unsigned,
            trusted_names: &[],
            trusted_keys: &[],
            secure_boot: &secure_boot,
            chip_signed: None,
            uptime_secs: self.0.hal.now_ms() / 1000,
            ip: std::net::Ipv4Addr::LOCALHOST,
            rssi: None,
            free_heap: 0,
            heap_total: 0,
            heap_peak: 0,
            stack_total: 0,
            stack_peak: 0,
            ram_total: 0,
            image_size: None,
            slot_size: None,
            flash_size: 0,
            tx_rest_ok: None,
            config: self.0.settings.get(),
            bus: Default::default(),
            losses: Default::default(),
            arbitration: openebus_device::timing::ArbitrationStats::new(),
            log_port: 0,
            updates: self.updates(),
            rollback: Default::default(),
        };
        f(&info)
    }

    fn ssid(&self) -> Option<String> {
        // sim: not simulated yet
        Some("simulator".into())
    }

    async fn write_log(&self, conn: &mut SimConn) -> Result<(), std::io::Error> {
        // sim: not simulated yet
        conn.write_all(b"the simulator has no log yet\n").await
    }

    fn file(&self, path: &str) -> Option<&'static openebus_device::server::File> {
        self.0.files.get(path).copied()
    }

    // --- settings ---
    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        self.0.settings.update(&self.0.hal, update).await
    }

    async fn save_wifi(&self, _ssid: &str, _password: &str) -> Result<(), &'static str> {
        // sim: not simulated yet
        Ok(())
    }

    async fn forget_wifi(&self) -> Result<(), &'static str> {
        // sim: not simulated yet
        Ok(())
    }

    async fn factory_reset(&self, _keep_wifi: bool) -> Result<(), &'static str> {
        // sim: not simulated yet (nothing is deleted)
        Ok(())
    }

    fn trial_remaining(&self) -> Option<u64> {
        None
    }

    async fn dismiss_rollback(&self) {
        // sim: not simulated yet
    }

    /// A reboot: tells the supervisor, which drops every connection (this
    /// task included) and boots again from the storage.
    async fn restart(&self) -> ! {
        self.0.restart.notify_one();
        loop {
            std::future::pending::<()>().await;
        }
    }

    // --- owner keys (real) ---
    fn owner_keys(&self) -> Vec<(usize, OwnerKey)> {
        self.0.owners.owner_keys()
    }

    fn builtin_key_names(&self) -> &'static [&'static str] {
        &[]
    }

    fn check_owner_key(&self, id: &[u8; 32], name: &str) -> Result<(), OwnerKeyError> {
        self.0.owners.check_add(id, name).map(|_| ())
    }

    async fn add_owner_key(&self, id: [u8; 32], name: &str) -> Result<usize, String> {
        self.0.owners.add(&self.0.hal, id, name).await
    }

    async fn remove_owner_key(&self, slot: usize) -> Result<(), String> {
        self.0.owners.remove(&self.0.hal, slot).await.map(|_| ())
    }

    fn confirm(&self, what: &'static str) -> SimConfirm {
        SimConfirm {
            inner: self.0.clone(),
            what,
        }
    }

    fn button_waiting_ms(&self) -> Option<u64> {
        self.0.hal.confirm_waiting_ms()
    }

    // --- automatic updates ---
    fn updates(&self) -> UpdatesStatus {
        // sim: not simulated yet
        UpdatesStatus::default()
    }

    async fn set_updates(&self, _update: &SettingsUpdate) -> Result<UpdatesStatus, String> {
        // sim: not simulated yet
        Err(NOT_YET.into())
    }

    async fn check_updates(&self) -> Result<UpdatesStatus, RequestError> {
        // sim: not simulated yet
        Err(RequestError::NoServer)
    }

    fn install_update(&self) -> Result<(), RequestError> {
        // sim: not simulated yet
        Err(RequestError::NoServer)
    }

    // --- values and device definitions ---
    fn values_head_json(&self, _language: &str) -> String {
        // sim: not simulated yet
        r#"{"categories":[],"devices":[],"count":0,"dropped":0,"values":["#.into()
    }

    fn value_json(&self, _index: usize, _language: &str) -> Option<String> {
        // sim: not simulated yet
        None
    }

    fn devices(&self) -> Vec<DeviceSetting> {
        // sim: not simulated yet
        Vec::new()
    }

    async fn set_devices(&self, _devices: &[DeviceSetting]) -> Result<(), SaveError<DevicesError>> {
        // sim: not simulated yet
        Err(SaveError::Storage)
    }

    fn catalog_stale(&self) -> bool {
        false
    }

    async fn fetch_catalog(&self) -> Result<(), RequestError> {
        // sim: not simulated yet
        Err(RequestError::NoServer)
    }

    fn library_json(&self) -> String {
        // sim: not simulated yet
        r#"{"types":[],"catalog":false}"#.into()
    }

    fn definitions_json(&self) -> String {
        // sim: not simulated yet
        r#"{"available":true,"installed":[],"missing":[],"problems":[],"free":0,"size":0}"#.into()
    }

    async fn install_definition(&self, _file: &[u8]) -> Result<InstallOutcome, String> {
        // sim: not simulated yet
        Err(NOT_YET.into())
    }

    fn download_definitions(&self, _types: Vec<String>) -> Result<(), RequestError> {
        // sim: not simulated yet
        Err(RequestError::NoServer)
    }

    fn remove_definition(&self, _name: &str) -> Result<(), String> {
        // sim: not simulated yet
        Err(NOT_YET.into())
    }

    // --- MQTT ---
    fn mqtt(&self) -> MqttStatus {
        // sim: not simulated yet
        MqttStatus::new(
            &MqttSettings::default(),
            MqttState::Off,
            None,
            0,
            None,
            None,
        )
    }

    async fn set_mqtt(
        &self,
        _update: &MqttSettingsUpdate,
    ) -> Result<MqttStatus, SaveError<MqttSettingsError>> {
        // sim: not simulated yet
        Err(SaveError::Storage)
    }

    // --- connections that stay ---
    async fn firmware_upload(
        &self,
        conn: &mut SimConn,
        _params: Option<OtaParams>,
        _initial: &[u8],
    ) {
        // sim: not simulated yet
        let _ = openebus_device::server::respond(
            conn,
            "501 Not Implemented",
            "text/plain",
            b"ERROR:not in the simulator yet\n",
        )
        .await;
    }

    async fn websocket(
        &self,
        conn: &mut SimConn,
        _key: &str,
        _basic: bool,
        _session: Option<session::Id>,
    ) {
        // sim: not simulated yet
        let _ = openebus_device::server::respond(
            conn,
            "503 Service Unavailable",
            "application/json",
            br#"{"error":"the WebSocket API is not in the simulator yet"}"#,
        )
        .await;
    }
}
