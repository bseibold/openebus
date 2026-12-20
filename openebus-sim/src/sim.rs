//! [`Sim`]: one boot of the simulated adapter, the server's [`Platform`].
//!
//! Real, with the device crate's own logic on a [`SimHal`]: login, password
//! and sessions, settings, owner keys (and the button that confirms them),
//! the status, the device definitions (the `defs` partition is in the
//! [`SimHal`]'s memory and survives reboots), the device bindings and the
//! decoded values, fed by the replay telegrams ([`Sim::replay`]), and the
//! updates: the check, the download into a RAM slot and the reboot into the
//! new image, the catalog and the downloads of device definitions, all from
//! an update server over plain http ([`crate::net`]), and the MQTT client
//! (settings, status and the publishing to a broker over plain TCP; TLS is
//! not simulated), the WebSocket API (`/ws`, the session of
//! `openebus_device::ws`; the replay telegrams are its events, the send
//! requests are answered by [`Sim::driver`]) and the log (`/api/log`).
//! Everything else is a stub, marked `// sim: not simulated yet`.
//!
//! The running firmware ([`crate::image`]) is an image header with made-up
//! metadata at first; an installed image replaces it at the next boot, and
//! the status shows its version, build and signature. There is no trial
//! after an update: the new image counts as confirmed at once, and
//! nothing rolls back.
//!
//! The button: a confirmation (a new owner key) or a button login waits for
//! a press, as on the adapter ([`Inner::press`], the test hook
//! `Handle::press_button`). With [`crate::Options::auto_button`] the
//! simulated owner presses by itself: at once for a confirmation, shortly
//! after the request for a button login.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use openebus_api::{
    Byte, Config, ConfigUpdate, ErrorCode, FromDevice, Hex, ResultMsg, TelegramMsg,
};
use openebus_device::api::SendRequest;
use openebus_device::auth::{ButtonError, Caller, Login};
use openebus_device::config::Settings;
use openebus_device::defs::{self, InstallOutcome, Source};
use openebus_device::hal::mem::{MemSink, MemSlot};
use openebus_device::hal::{Button, Clock, Random};
use openebus_device::mqtt::{self, MqttSettingsError, MqttSettingsUpdate, MqttStatus};
use openebus_device::ota::{Confirm, OtaError, OtaParams, Running};
use openebus_device::ownerkeys::{OwnerKey, OwnerKeyError, Store};
use openebus_device::replay::Replay;
use openebus_device::secureboot::SecureBootState;
use openebus_device::selfcheck::{self, SignatureStatus};
use openebus_device::server::{
    ButtonLoginError, PasswordError, PasswordOp, Platform, RequestError, SaveError,
};
use openebus_device::session;
use openebus_device::status::StatusInfo;
use openebus_device::updates::{self, Ctx, Host, SettingsUpdate, Updater, UpdatesStatus};
use openebus_device::values::{self, DeviceSetting, DevicesError, SetError};
use openebus_image::Metadata;
use tokio::sync::Notify;

use crate::logbuf;

use crate::bus::SimBus;
use crate::conn::SimConn;
use crate::hal::SimHal;
use crate::image;
use crate::net::SimNet;
use crate::ui::Files;

/// The MAC address of the simulated adapter (locally administered), for
/// the MQTT client id `openebus-000001`.
const MAC: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0x01];

/// How long a confirmation waits for the press (as on the adapter).
const CONFIRM_MS: u64 = 60_000;
/// How long the simulated bus takes for one send request.
const SEND_MS: u64 = 20;
/// Delay of the automatic press of a button login.
const AUTO_LOGIN_PRESS: Duration = Duration::from_millis(300);

/// The state of one boot; shared by the connection tasks.
pub struct Inner {
    pub(crate) hal: SimHal,
    settings: Settings,
    login: Login,
    owners: Store,
    defs: defs::Store,
    values: values::Store,
    updater: Updater,
    mqtt: mqtt::Client,
    /// The simulated eBUS: events, results, requests, counters.
    pub(crate) bus: SimBus,
    /// The WebSocket sessions.
    ws: openebus_device::ws::State,
    /// The round of the replay (the answers follow its values).
    round: Cell<u32>,
    /// The inactive app slot, which outlives the boot.
    slot: Rc<MemSlot>,
    /// The running image (at first only its header).
    image: Rc<Vec<u8>>,
    /// An update installed it (there is a signature to check).
    installed: bool,
    signature: SignatureStatus,
    /// Random number of this boot (the status shows it).
    boot_id: u64,
    files: Rc<Files>,
    auto_button: bool,
    /// A press confirmed the waiting confirmation.
    pressed: Cell<bool>,
    press: Notify,
    /// `restart()` was called.
    pub(crate) restart: Notify,
}

impl Inner {
    fn ctx(&self) -> Ctx<'_, SimHal, Inner> {
        Ctx {
            hal: &self.hal,
            host: self,
            defs: &self.defs,
            values: &self.values,
            owners: &self.owners,
        }
    }

    /// The self-check of the installed image, as the firmware does it at
    /// boot: is it signed by a key it trusts?
    fn check_signature(&self) -> SignatureStatus {
        let Some(block) = image::block_of(&self.image) else {
            return SignatureStatus::Mismatch;
        };
        selfcheck::check_image(
            &block,
            &self.owners.keys(),
            image::SLOT_SIZE as usize,
            4096,
            |at, buf| {
                self.image
                    .get(at..at + buf.len())
                    .map(|bytes| buf.copy_from_slice(bytes))
                    .ok_or(())
            },
        )
    }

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

/// What a boot starts from, besides the storage.
pub(crate) struct Boot {
    pub files: Rc<Files>,
    pub auto_button: bool,
    /// Compiled-in trust: the keys of firmware images and their names, and
    /// those of device definitions.
    pub firmware_keys: &'static [[u8; 32]],
    pub key_names: &'static [&'static str],
    pub definitions_keys: &'static [[u8; 32]],
    /// The default update server (empty: none).
    pub update_server: &'static str,
    pub slot: Rc<MemSlot>,
    pub image: Rc<Vec<u8>>,
    pub installed: bool,
}

/// The build's constants of the simulated adapter.
fn updater_config(update_server: &'static str) -> updates::Config {
    updates::Config {
        default_server: update_server,
        default_channel: image::CHANNEL,
        board: image::BOARD,
        user_agent: concat!("openebus-sim/", env!("CARGO_PKG_VERSION")),
        first_check_secs: 300,
        hour_secs: 3600,
    }
}

/// Milliseconds since the first call (the OTA session logs how long a
/// verification took).
fn process_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// One boot of the simulated adapter.
#[derive(Clone)]
pub struct Sim(pub(crate) Rc<Inner>);

impl Sim {
    /// Boots: fresh state loaded from the storage in `hal`.
    pub(crate) async fn boot(hal: SimHal, boot: Boot) -> Self {
        let Boot {
            files,
            auto_button,
            firmware_keys,
            key_names,
            definitions_keys,
            update_server,
            slot,
            image,
            installed,
        } = boot;
        let boot_id = u64::from_le_bytes(hal.random16()[..8].try_into().expect("8 bytes"));
        let inner = Inner {
            hal,
            settings: Settings::new(),
            login: Login::new(),
            owners: Store::new(firmware_keys, key_names, definitions_keys),
            defs: defs::Store::new(openebus_library::BASE),
            values: values::Store::new(),
            updater: Updater::new(updater_config(update_server)),
            mqtt: mqtt::Client::new(mqtt::Config {
                origin_name: "openebus-sim",
                origin_version: env!("CARGO_PKG_VERSION"),
            }),
            bus: SimBus::new(),
            ws: openebus_device::ws::State::new(),
            round: Cell::new(0),
            slot,
            image,
            installed,
            signature: SignatureStatus::Unsigned,
            boot_id,
            files,
            auto_button,
            pressed: Cell::new(false),
            press: Notify::new(),
            restart: Notify::new(),
        };
        inner.settings.load(&inner.hal).await;
        inner.login.load(&inner.hal).await;
        inner.owners.load(&inner.hal).await;
        // as on the adapter: the records are read and the obsolete ones
        // erased before anything borrows from the partition, then the
        // bindings are bound against the library
        inner.defs.init(&inner.hal);
        inner.values.load(&inner.hal, &inner.defs).await;
        inner.updater.load(&inner.hal).await;
        inner.mqtt.load(&inner.hal).await;
        let mut inner = inner;
        if inner.installed {
            inner.signature = inner.check_signature();
        }
        Sim(Rc::new(inner))
    }

    /// The update task: the scheduled checks and the commands of the web
    /// interface. Runs until dropped.
    pub(crate) async fn update_task(self) {
        let inner = &*self.0;
        inner.updater.run(inner.ctx(), || SimNet).await;
    }

    /// The MQTT task: keeps the connection to the broker while MQTT is
    /// enabled. Runs until dropped.
    pub(crate) async fn mqtt_task(self) {
        let inner = &*self.0;
        inner
            .mqtt
            .run(&inner.hal, || SimNet, &inner.defs, &inner.values, MAC)
            .await;
    }

    /// Feeds the replay telegrams (`openebus_device::replay`: the Wolf CHA
    /// at address 08, the outside temperature changing every round) to the
    /// decoder and the WebSocket clients, one every `interval`, as if they
    /// came from the bus. Runs until dropped.
    pub(crate) async fn replay(self, interval: Duration) {
        let mut replay = Replay::new();
        let mut ticker = tokio::time::interval(interval);
        self.0.bus.update_stats(|s| s.signal = true);
        loop {
            ticker.tick().await;
            let ts = self.0.hal.now_ms();
            let t = replay.next_telegram(ts);
            self.0.round.set(replay.round());
            self.0
                .values
                .on_telegram(&self.0.defs, &t, values::now_s(&self.0.hal));
            self.0.bus.update_stats(|s| s.decoded += 1);
            self.0.bus.publish(None, FromDevice::Telegram(t));
        }
    }

    /// The simulated bus driver: takes the send requests one after the other
    /// and answers them. The telegrams the replay knows (a request for the
    /// same destination, command and data) get their recorded response;
    /// a broadcast or a message to a master succeeds without one; the
    /// destination of anything else does not answer (`no_ack`). Sending
    /// disabled in the settings and the adapter's own address are refused
    /// as the driver does. The telegram of a request that reached the bus
    /// goes to the WebSocket clients like any other. Runs until dropped.
    pub(crate) async fn driver(self) {
        let inner = &*self.0;
        let Some(mut requests) = inner.bus.take_requests() else {
            return;
        };
        while let Some(SendRequest { conn, id, request }) = requests.recv().await {
            let config = inner.settings.get();
            let result = if !config.tx_enabled {
                Err(ErrorCode::TxDisabled)
            } else if request.dst == config.address.0 {
                Err(ErrorCode::OwnAddress)
            } else {
                tokio::time::sleep(Duration::from_millis(SEND_MS)).await;
                answer(&request, inner.round.get())
            };
            let reached_bus = matches!(result, Ok(_) | Err(ErrorCode::NoAck));
            if reached_bus {
                let (response, unanswered) = match &result {
                    Ok(response) => (response.clone(), false),
                    Err(_) => (None, true),
                };
                let t = TelegramMsg {
                    ts: inner.hal.now_ms(),
                    src: config.address,
                    dst: Byte(request.dst),
                    pb: Byte(request.pb),
                    sb: Byte(request.sb),
                    data: Hex::from(&request.data),
                    response,
                    unanswered,
                    rejected: false,
                };
                inner
                    .values
                    .on_telegram(&inner.defs, &t, values::now_s(&inner.hal));
                inner.bus.publish(None, FromDevice::Telegram(t));
            }
            inner.bus.update_stats(|s| match &result {
                Ok(_) => {
                    s.decoded += 1;
                    s.sent_ok += 1;
                }
                Err(ErrorCode::NoAck) => {
                    s.unanswered += 1;
                    s.sent_failed += 1;
                    s.send_failures.no_ack += 1;
                }
                // refused before the bus: not counted, as in the driver
                Err(_) => {}
            });
            let msg = match result {
                Ok(response) => ResultMsg {
                    id,
                    ok: true,
                    response,
                    error: None,
                },
                Err(error) => {
                    log::info!("send failed: {error}");
                    ResultMsg::err(id, error)
                }
            };
            inner.bus.publish(Some(conn), FromDevice::Result(msg));
        }
    }
}

/// What the bus answers to `request` in replay round `round`: the response
/// of the replay telegram with the same destination, command and data, none
/// for a broadcast or a message to a master; else nobody answers.
fn answer(request: &ebus_protocol::Request, round: u32) -> Result<Option<Hex>, ErrorCode> {
    use openebus_device::replay::{TELEGRAMS, telegram};
    if request.dst == ebus_protocol::symbols::BROADCAST
        || ebus_protocol::symbols::is_master(request.dst)
    {
        return Ok(None);
    }
    TELEGRAMS
        .iter()
        .map(|line| telegram(line, round, 0))
        .find(|t| {
            t.dst.0 == request.dst
                && t.pb.0 == request.pb
                && t.sb.0 == request.sb
                && t.data.0 == request.data.as_slice()
                && t.response.is_some()
        })
        .map(|t| t.response)
        .ok_or(ErrorCode::NoAck)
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

/// What the updater needs of the simulated adapter: the RAM slot, no trial
/// (an installed image is confirmed at once), no migration.
impl Host for Inner {
    type Sink = MemSink;

    fn open_sink(&self) -> Option<MemSink> {
        self.slot.open()
    }

    fn running<'a>(
        &'a self,
        trusted: &'a [[u8; 32]],
        secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a> {
        Running {
            metadata: Metadata::parse(&self.image).expect("the running image has metadata"),
            trusted_keys: trusted,
            secure_boot,
            secure_version: openebus_image::secure_version(&self.image).unwrap_or(0),
            slot_size: image::SLOT_SIZE,
            now_ms: process_ms,
        }
    }

    fn secure_boot(&self) -> Option<SecureBootState> {
        None
    }

    fn rolled_back(&self) -> Option<u64> {
        None
    }

    fn trial_remaining(&self) -> Option<u64> {
        None
    }

    fn migrating(&self) -> bool {
        false
    }

    fn last_client_send_secs(&self) -> Option<u64> {
        self.ws.last_client_send_secs()
    }

    fn heap_free(&self) -> usize {
        0
    }

    /// A reboot: tells the supervisor, which boots the installed image.
    async fn restart(&self) {
        self.restart.notify_one();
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
        let metadata = Metadata::parse(&self.0.image).expect("the running image has metadata");
        let build = image::build_id(metadata.build_time);
        self.0.owners.with_keys(|trusted_keys, trusted_names| {
            let info = StatusInfo {
                version: metadata.version,
                commit: metadata.commit,
                build: &build,
                board: image::BOARD,
                board_id: metadata.board,
                channel: metadata.channel,
                dirty: metadata.dirty(),
                build_time: metadata.build_time,
                secure_version: openebus_image::secure_version(&self.0.image).unwrap_or(0),
                signature: self.0.signature,
                trusted_names,
                trusted_keys,
                secure_boot: &secure_boot,
                chip_signed: None,
                uptime_secs: self.0.hal.now_ms() / 1000,
                boot_id: self.0.boot_id,
                ip: std::net::Ipv4Addr::LOCALHOST,
                rssi: None,
                free_heap: 0,
                heap_total: 0,
                heap_peak: 0,
                stack_total: 0,
                stack_peak: 0,
                ram_total: 0,
                image_size: self.0.installed.then_some(self.0.image.len() as u32),
                slot_size: Some(image::SLOT_SIZE),
                flash_size: 0,
                tx_rest_ok: None,
                config: self.0.settings.get(),
                bus: self.0.bus.stats(),
                losses: self.0.bus.losses(),
                arbitration: openebus_device::timing::ArbitrationStats::new(),
                log_port: 0,
                updates: self.updates(),
                rollback: Default::default(),
            };
            f(&info)
        })
    }

    fn ssid(&self) -> Option<String> {
        // sim: not simulated yet
        Some("simulator".into())
    }

    async fn write_log(&self, conn: &mut SimConn) -> Result<(), std::io::Error> {
        openebus_device::ringlog::dump(conn, logbuf::begin(), logbuf::read).await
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

    // --- automatic updates (real) ---
    fn updates(&self) -> UpdatesStatus {
        self.0.updater.status()
    }

    async fn set_updates(&self, update: &SettingsUpdate) -> Result<UpdatesStatus, String> {
        self.0.updater.set_settings(&self.0.hal, update).await
    }

    async fn check_updates(&self) -> Result<UpdatesStatus, RequestError> {
        self.0.updater.check_now(&self.0.hal).await
    }

    fn install_update(&self) -> Result<(), RequestError> {
        self.0.updater.install_now(&*self.0)
    }

    // --- values and device definitions (real) ---
    fn values_head_json(&self, language: &str) -> String {
        self.0.values.head_json(&self.0.defs, language)
    }

    fn value_json(&self, index: usize, language: &str) -> Option<String> {
        self.0
            .values
            .value_json(&self.0.hal, &self.0.defs, index, language)
    }

    fn devices(&self) -> Vec<DeviceSetting> {
        self.0.values.settings()
    }

    async fn set_devices(&self, devices: &[DeviceSetting]) -> Result<(), SaveError<DevicesError>> {
        self.0
            .values
            .set(&self.0.hal, &self.0.defs, devices)
            .await
            .map_err(|e| match e {
                SetError::Invalid(e) => SaveError::Invalid(e),
                SetError::Storage => SaveError::Storage,
            })?;
        // fetches the types that are not installed yet
        self.0.updater.request_missing(&self.0.defs, &self.0.values);
        Ok(())
    }

    fn catalog_stale(&self) -> bool {
        self.0.defs.catalog_stale(&self.0.hal)
    }

    async fn fetch_catalog(&self) -> Result<(), RequestError> {
        self.0.updater.catalog_now(&self.0.hal).await
    }

    fn library_json(&self) -> String {
        self.0.defs.library_json()
    }

    fn definitions_json(&self) -> String {
        self.0
            .defs
            .status_json(&self.0.hal, self.0.values.missing_types(&self.0.defs))
    }

    async fn install_definition(&self, file: &[u8]) -> Result<InstallOutcome, String> {
        let trusted = self.0.owners.definitions_keys();
        let outcome = self
            .0
            .defs
            .install(&self.0.hal, &trusted, file, Source::Upload, || Ok(()))
            .await?;
        if matches!(outcome, InstallOutcome::Installed { .. }) {
            self.0.values.library_changed(&self.0.defs);
        }
        Ok(outcome)
    }

    fn download_definitions(&self, types: Vec<String>) -> Result<(), RequestError> {
        self.0.updater.definitions_now(types)
    }

    fn remove_definition(&self, name: &str) -> Result<(), String> {
        self.0.defs.remove(&self.0.hal, name)?;
        self.0.values.library_changed(&self.0.defs);
        Ok(())
    }

    // --- MQTT ---
    fn mqtt(&self) -> MqttStatus {
        self.0.mqtt.status(&self.0.hal)
    }

    async fn set_mqtt(
        &self,
        update: &MqttSettingsUpdate,
    ) -> Result<MqttStatus, SaveError<MqttSettingsError>> {
        self.0
            .mqtt
            .set(&self.0.hal, update)
            .await
            .map_err(|e| match e {
                mqtt::SetError::Invalid(e) => SaveError::Invalid(e),
                mqtt::SetError::Storage => SaveError::Storage,
            })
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
        key: &str,
        basic: bool,
        session: Option<session::Id>,
    ) {
        openebus_device::ws::serve(&self.0.ws, self, &self.0.bus, conn, key, basic, session).await;
    }
}

/// The WebSocket sessions' view of the adapter.
impl openebus_device::ws::Host for Sim {
    fn identity(&self) -> (&str, &str) {
        let metadata = Metadata::parse(&self.0.image).expect("the running image has metadata");
        (metadata.version, image::BOARD)
    }

    fn now_ms(&self) -> u64 {
        self.0.hal.now_ms()
    }

    async fn sleep_ms(&self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    fn config(&self) -> Config {
        self.0.settings.get()
    }

    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        self.0.settings.update(&self.0.hal, update).await
    }

    fn password_set(&self) -> bool {
        self.0.login.password_set()
    }

    fn session_active(&self, id: &session::Id) -> bool {
        self.0.login.session_active(&self.0.hal, id)
    }

    fn challenge(&self) -> Option<openebus_api::auth::Challenge> {
        self.0.login.challenge(&self.0.hal)
    }

    async fn check_plain(&self, password: &str) -> bool {
        self.0.login.check_plain(&self.0.hal, password).await
    }

    async fn check_proof(&self, nonce: &str, proof: &str) -> bool {
        self.0.login.check_proof(&self.0.hal, nonce, proof).await
    }
}
