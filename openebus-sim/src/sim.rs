//! [`Sim`]: one boot of the simulated adapter. The server's platform is the
//! generic `openebus_device::device::Device` ([`Sim::device`]); what differs
//! from the adapter is [`Board`], implemented here.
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

use openebus_api::{Byte, ErrorCode, FromDevice, Hex, ResultMsg, TelegramMsg};
use openebus_device::api::SendRequest;
use openebus_device::auth::Login;
use openebus_device::config::Settings;
use openebus_device::defs;
use openebus_device::device::{Board, BoardConn, BoardInfo, Device, Parts};
use openebus_device::hal::mem::{MemSink, MemSlot};
use openebus_device::hal::{Button, Clock, Random};
use openebus_device::mqtt;
use openebus_device::ota::{Confirm, OtaError, OtaParams, Running};
use openebus_device::ownerkeys::Store;
use openebus_device::replay::Replay;
use openebus_device::secureboot::SecureBootState;
use openebus_device::selfcheck::{self, SignatureStatus};
use openebus_device::server::File;
use openebus_device::timing::ArbitrationStats;
use openebus_device::updates::{self, Updater};
use openebus_device::values;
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
    /// Build id of the running image.
    build: String,
    files: Rc<Files>,
    auto_button: bool,
    /// A press confirmed the waiting confirmation.
    pressed: Cell<bool>,
    press: Notify,
    /// `restart()` was called.
    pub(crate) restart: Notify,
}

impl Inner {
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
        let build = image::build_id(
            Metadata::parse(&image)
                .expect("the running image has metadata")
                .build_time,
        );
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
            build,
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
        let device = self.device();
        inner.updater.run(device.ctx(), || SimNet).await;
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

impl Sim {
    /// The device logic on this boot's state: the server's platform, the
    /// WebSocket sessions' host and the updater's host.
    pub(crate) fn device(&self) -> Device<'_, SimHal, Sim> {
        let inner = &*self.0;
        Device::new(
            Parts {
                settings: &inner.settings,
                login: &inner.login,
                owners: &inner.owners,
                defs: &inner.defs,
                values: &inner.values,
                updater: &inner.updater,
                mqtt: &inner.mqtt,
                ws: &inner.ws,
            },
            &inner.hal,
            self.clone(),
        )
    }
}

/// What differs from the adapter: the RAM slot, the made-up image, no WiFi,
/// no trial (an installed image is confirmed at once), no migration, the
/// button pressed by a test or by itself; the firmware upload is not
/// simulated yet.
impl Board for Sim {
    type Confirm = SimConfirm;
    type Sink = MemSink;
    type Bus = SimBus;

    fn bus(&self) -> &SimBus {
        &self.0.bus
    }

    fn identity(&self) -> (&str, &str) {
        let metadata = Metadata::parse(&self.0.image).expect("the running image has metadata");
        (metadata.version, image::BOARD)
    }

    fn info(&self) -> BoardInfo<'_> {
        let inner = &*self.0;
        let metadata = Metadata::parse(&inner.image).expect("the running image has metadata");
        BoardInfo {
            version: metadata.version,
            commit: metadata.commit,
            build: &inner.build,
            board: image::BOARD,
            board_id: metadata.board,
            channel: metadata.channel,
            dirty: metadata.dirty(),
            build_time: metadata.build_time,
            secure_version: openebus_image::secure_version(&inner.image).unwrap_or(0),
            signature: inner.signature,
            secure_boot: SecureBootState::off(),
            chip_signed: None,
            boot_id: inner.boot_id,
            ip: std::net::Ipv4Addr::LOCALHOST,
            rssi: None,
            free_heap: 0,
            heap_total: 0,
            heap_peak: 0,
            stack_total: 0,
            stack_peak: 0,
            ram_total: 0,
            image_size: inner.installed.then_some(inner.image.len() as u32),
            slot_size: Some(image::SLOT_SIZE),
            flash_size: 0,
            tx_rest_ok: None,
            bus: inner.bus.stats(),
            losses: inner.bus.losses(),
            arbitration: ArbitrationStats::new(),
            log_port: 0,
            rollback: Default::default(),
        }
    }

    fn ssid(&self) -> Option<String> {
        // sim: not simulated yet
        Some("simulator".into())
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

    /// A reboot: tells the supervisor, which drops every connection (this
    /// task included) and boots again from the storage.
    async fn restart(&self) -> ! {
        self.0.restart.notify_one();
        loop {
            std::future::pending::<()>().await;
        }
    }

    fn trial_remaining(&self) -> Option<u64> {
        None
    }

    async fn dismiss_rollback(&self) {
        // sim: not simulated yet
    }

    fn rolled_back(&self) -> Option<u64> {
        None
    }

    fn migrating(&self) -> bool {
        false
    }

    fn confirm(&self, what: &'static str) -> SimConfirm {
        SimConfirm {
            inner: self.0.clone(),
            what,
        }
    }

    /// With the automatic button the simulated owner presses shortly after.
    fn button_login_started(&self) {
        if self.0.auto_button {
            let inner = self.0.clone();
            tokio::task::spawn_local(async move {
                tokio::time::sleep(AUTO_LOGIN_PRESS).await;
                inner.press();
            });
        }
    }

    fn file(&self, path: &str) -> Option<&'static File> {
        self.0.files.get(path).copied()
    }

    fn open_sink(&self) -> Option<MemSink> {
        self.0.slot.open()
    }

    fn running<'a>(
        &'a self,
        trusted: &'a [[u8; 32]],
        secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a> {
        Running {
            metadata: Metadata::parse(&self.0.image).expect("the running image has metadata"),
            trusted_keys: trusted,
            secure_boot,
            secure_version: openebus_image::secure_version(&self.0.image).unwrap_or(0),
            slot_size: image::SLOT_SIZE,
            now_ms: process_ms,
        }
    }

    fn secure_boot(&self) -> Option<SecureBootState> {
        None
    }

    fn heap_free(&self) -> usize {
        0
    }
}

impl BoardConn<SimConn> for Sim {
    async fn write_log(&self, conn: &mut SimConn) -> Result<(), std::io::Error> {
        openebus_device::ringlog::dump(conn, logbuf::begin(), logbuf::read).await
    }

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
}
