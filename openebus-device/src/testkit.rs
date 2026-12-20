//! The test kit: the device's behaviour, tested without hardware, sockets
//! or threads.
//!
//! A [`TestDevice`] is the device logic ([`Device`], the one
//! [`Platform`] of the firmware and the simulator) on the in-memory HAL
//! ([`Mem`] as "flash") with a made-up [`board`]: a button, a RAM slot for
//! updates, a running image, a WiFi network. A test calls the
//! [`Platform`] methods the HTTP server would call, feeds the bus
//! telegrams ([`TestDevice::telegram`]), serves an update server or a MQTT
//! broker on the [`MemNet`] ([`TestDevice::net`]), and checks what it can
//! see from outside: the answers, the stored data, the network traffic,
//! the restarts.
//!
//! ```
//! use openebus_device::testkit::TestDevice;
//! use openebus_device::server::Platform;
//! use openebus_device::testkit::MemConn;
//!
//! let td = TestDevice::new();
//! let p = td.platform();
//! assert!(!Platform::<MemConn>::password_set(p));
//! ```
//!
//! # Time
//!
//! The clock is fake and only moves when the kit moves it. A `sleep` (a
//! wrong password waits a second) completes when the executor has advanced
//! the clock that far, which it does as soon as nothing else can run: a
//! call costs no real time. [`TestDevice::advance_ms`] moves the clock
//! without running anything; [`TestDevice::run_for`] moves it while the
//! background tasks run.
//!
//! # Background tasks
//!
//! The updater's loop (scheduled checks, commands of the web interface) and
//! the MQTT client's loop run as tasks of the kit, started at every boot.
//! They run (are polled) only while the kit drives something:
//!
//! - [`TestDevice::call`] runs a `Platform` future together with the tasks
//!   until it completes (so `check_updates`, which waits for the updater,
//!   works); time advances as needed.
//! - [`TestDevice::run_for`] runs the tasks and advances the clock by
//!   exactly that much, then returns. Use it to let a scheduled check or a
//!   reconnect happen.
//!
//! The tasks stay where they were between calls. Everything is in the same
//! thread; the order is fixed, so tests are deterministic.
//!
//! # Restarts
//!
//! `Platform::restart` never returns. The fake board counts the call
//! ([`TestDevice::restarts`]) and unwinds with [`RestartRequested`]; the
//! kit catches it. [`TestDevice::expect_restart`] runs a future that must
//! restart the device; a restart from a background task (an update that is
//! installed) ends [`TestDevice::run_for`]. The boot is then over: every
//! further call panics until the test calls [`TestDevice::reboot`], which
//! starts the next boot (the test chooses the moment, so it can look at
//! the slot and the storage first). The restart is never done by the kit
//! itself.
//!
//! # Reboots
//!
//! [`TestDevice::reboot`] keeps "flash": the settings, keys and password in
//! the [`Mem`], the `defs` partition, the update slot, the clock, the
//! WiFi network. Everything else is new: the state structs (sessions, the
//! updater, the MQTT client, the WebSocket sessions), the definitions
//! library (rebuilt, with the erase of obsolete records at boot), the boot
//! id. An image the last update activated in the slot is the running one.
//! A boot leaks its state (a few kB), as the `defs` buffer does.
//!
//! # Connections
//!
//! [`TestDevice::websocket`] opens a WebSocket API connection (a
//! [`WsClient`]; the server side is a task). [`TestDevice::request`] sends
//! an HTTP request through the server's routing on a [`MemConn`], for the
//! few rules that live in the routes rather than in the [`Platform`] (a
//! confirmation that waits for the button, the refusal of a restart during
//! a trial, the answer sent before a restart); `write_log` and
//! `firmware_upload` of [`BoardConn`](crate::device::BoardConn) are
//! implemented for [`MemConn`] too (the upload answers `501`, as the
//! simulator's).
//!
//! # Writing a test
//!//!
//! ```ignore
//! let td = TestDevice::new();
//! td.call(|p| p.set_config(&update)).unwrap();       // Platform, async
//! let status = td.platform().password_set();         // Platform, sync
//! td.reboot();                                        // the new boot
//! ```
//!
//! Import the [`Platform`] trait only (not `ws::Host` or `updates::Host`,
//! whose methods have the same names).

extern crate std;

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::Wake;

use ebus_decode::Definitions;
use ebus_decode::image::{self, Select};
use embassy_futures::block_on;
use openebus_api::auth::Challenge;
use openebus_api::{Byte, FromDevice};
use openebus_image::sector::crc32;
use openebus_image::{Metadata, keys, sign, synthetic};

use crate::auth::Login;
use crate::config::Settings;
use crate::device::{Device, Parts};
use crate::hal::mem::{Mem, MemNet, MemSlot};
use crate::hal::{Button, Clock, Random};
use crate::mqtt;
use crate::ownerkeys;
use crate::replay;
use crate::server::{self, Platform};
use crate::updates::{self, Updater};
use crate::values::{self, DeviceSetting};
use crate::{defs, ws};

pub mod board;
mod conn;
mod hal;
pub mod mqtt_packets;
mod wsclient;

pub use board::{BOARD, KitBoard, KitConfirm, RestartRequested};
pub use conn::{MemConn, Reply, Request, basic_header, cookie};
pub use hal::KitHal;
pub use wsclient::WsClient;

use board::{BoardData, KitBus, Shared};

/// The device the kit tests: the generic [`Device`] on the kit's HAL and
/// board.
pub type Dev = Device<'static, KitHal, KitBoard>;

/// Build time of the image the device starts with (Unix seconds): an update
/// must be newer.
pub const BUILD_TIME: u64 = 1_700_000_000;
/// Version of the image the device starts with.
pub const VERSION: &str = "1.0.0";
/// The update server the device starts with (the host is not looked at).
pub const UPDATE_SERVER: &str = "http://updates.test/updates";
/// Where the update server of the kit serves the manifest of the `dev`
/// channel and the image.
pub const MANIFEST_PATH: &str = "/updates/kit/dev/manifest.json";
pub const FIRMWARE_PATH: &str = "/updates/kit/dev/fw.bin";
/// The MAC address of the kit's device (MQTT client id `openebus-000001`).
pub const MAC: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0x01];

/// Most rounds of the executor before it gives up (a loop that never
/// settles).
const MAX_ROUNDS: u32 = 1_000_000;

fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

// ---------------------------------------------------------------------------
// Test data

const KEY_TRUSTED: &str = include_str!("../../openebus-image/tests/fixtures/keys/a.pem");
const KEY_OTHER: &str = include_str!("../../openebus-image/tests/fixtures/keys/b.pem");

/// Who signs an image or a definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signer {
    /// The key the device trusts (built into the firmware, for definitions
    /// too).
    Trusted,
    /// A key nobody trusts (until the owner adds it).
    Other,
}

impl Signer {
    fn pem(self) -> &'static str {
        match self {
            Self::Trusted => KEY_TRUSTED,
            Self::Other => KEY_OTHER,
        }
    }

    /// The key id (public key digest) of the signer.
    pub fn key_id(self) -> [u8; 32] {
        keys::key_id(&keys::parse_public_pem(self.pem()).expect("fixture key")).expect("key id")
    }
}

/// Signing is slow in debug builds: what was signed once is kept.
fn cached(key: String, make: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    static CACHE: OnceLock<Mutex<HashMap<String, Vec<u8>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    if let Some(found) = cache.lock().expect("cache").get(&key) {
        return found.clone();
    }
    let made = make();
    cache.lock().expect("cache").insert(key, made.clone());
    made
}

/// A firmware image for the kit's board, not signed: `version` on `channel`,
/// built at `build_time` (Unix seconds; the device runs one of
/// [`BUILD_TIME`]).
pub fn firmware(version: &str, channel: &str, build_time: u64) -> Vec<u8> {
    synthetic::image(&synthetic::Spec {
        board: BOARD,
        chip_id: 5,
        version,
        channel,
        commit: "9a8b7c6d",
        build_time,
        ..synthetic::Spec::default()
    })
}

/// The same, signed by `signer`.
pub fn signed_firmware(version: &str, channel: &str, build_time: u64, signer: Signer) -> Vec<u8> {
    cached(
        alloc::format!("fw {version} {channel} {build_time} {signer:?}"),
        || {
            let key = keys::parse_private_pem(signer.pem()).expect("fixture key");
            sign::sign(&firmware(version, channel, build_time), &key)
                .expect("signed")
                .0
        },
    )
}

/// The manifest of `image` as the update server serves it (what
/// `openebus image publish` writes from the image's metadata), for
/// `channel`.
pub fn manifest(image: &[u8], channel: &str) -> Vec<u8> {
    let m = Metadata::parse(image).expect("an openebus image");
    serde_json::json!({
        "format": 1,
        "board": m.board,
        "channel": channel,
        "version": m.version,
        "build_time": m.build_time,
        "secure_version": 0,
        "commit": m.commit,
        "size": image.len(),
        "crc32": crc32(image),
        "file": "fw.bin",
    })
    .to_string()
    .into_bytes()
}

/// Where the device definitions of the tests are.
const DEFINITIONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/definitions");

/// The definition image of device type `name` (`wolf/cha`) from
/// `testdata/definitions`, as `openebus definitions build` makes it, not
/// signed.
pub fn definition(name: &str) -> Vec<u8> {
    cached(alloc::format!("def {name}"), || {
        let defs = Definitions::load_with_types(
            std::path::Path::new(DEFINITIONS).join("all.toml"),
            &[name],
        )
        .expect("definitions of the test data");
        image::write(defs.model(), Select::Type(0)).expect("definition image")
    })
}

/// The definition image of `wolf/cha` with another title: a new version of
/// the same device type (its digest differs).
pub fn definition_titled(title: &str) -> Vec<u8> {
    let path = std::path::Path::new(DEFINITIONS).join("wolf/cha.toml");
    let text = std::fs::read_to_string(path).expect("wolf/cha.toml of the test data");
    let changed = text.replacen(
        "title = \"Wolf CHA\"",
        &alloc::format!("title = {title:?}"),
        1,
    );
    assert_ne!(changed, text, "the title of wolf/cha.toml changed");
    let defs = Definitions::from_toml_with_types(
        "include = [\"categories\", \"standard/ebus\"]",
        |name| {
            if name == "wolf/cha" {
                return Ok(changed.clone());
            }
            let file = std::path::Path::new(DEFINITIONS).join(alloc::format!("{name}.toml"));
            std::fs::read_to_string(file).map_err(|e| e.to_string())
        },
        &["wolf/cha"],
    )
    .expect("definitions of the test data");
    image::write(defs.model(), Select::Type(0)).expect("definition image")
}

/// The definition image of `name`, signed by `signer`.
pub fn signed_definition(name: &str, signer: Signer) -> Vec<u8> {
    cached(alloc::format!("sdef {name} {signer:?}"), || {
        let key = keys::parse_private_pem(signer.pem()).expect("fixture key");
        sign::sign_blob(&definition(name), &key).expect("signed").0
    })
}

/// A device binding for `/api/devices`.
pub fn device(name: &str, address: u8, device_type: Option<&str>) -> DeviceSetting {
    DeviceSetting {
        address: Byte(address),
        name: name.into(),
        device_type: device_type.map(String::from),
    }
}

/// The proof of the login challenge `c`, as a client computes it (hex).
pub fn login_proof(c: &Challenge, password: &str) -> String {
    use openebus_api::auth as proto;
    let salt = proto::unhex(&c.salt).expect("hex salt");
    let key = proto::derive(c.scheme, password, &salt, c.iterations);
    proto::hex(&proto::login_proof(
        &key,
        &proto::unhex(&c.nonce).expect("hex nonce"),
    ))
}

// ---------------------------------------------------------------------------
// The executor

#[derive(Default)]
struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

enum Step<R> {
    Done(R),
    Restarted,
    Elapsed,
}

type Task = Pin<Box<dyn Future<Output = ()>>>;

/// What one boot consists of (leaked: the tasks and the device borrow it
/// for good).
struct Boot {
    dev: &'static Dev,
    hal: &'static hal::KitHal,
    settings: &'static Settings,
    login: &'static Login,
    values: &'static values::Store,
    defs: &'static defs::Store,
    bus: KitBus,
}

/// The device logic with the in-memory HAL and a made-up board. See the
/// [module](self) documentation.
pub struct TestDevice {
    shared: Rc<Shared>,
    net: MemNet,
    boot: Boot,
    tasks: RefCell<Vec<Task>>,
    /// The running image of the next boot.
    image: RefCell<Vec<u8>>,
    boots: Cell<u32>,
}

impl Default for TestDevice {
    fn default() -> Self {
        Self::new()
    }
}

impl TestDevice {
    /// A new device that has never run: default settings, no password, the
    /// built-in definitions only, a button, WiFi network `kit-net`, firmware
    /// [`VERSION`] on the `dev` channel, no trial, no migration, no network
    /// answers (everything is `404`).
    pub fn new() -> Self {
        let mem = Rc::new(Mem::new());
        mem.button.set(true);
        let shared = Rc::new(Shared {
            mem,
            slot: MemSlot::new(board::SLOT_SIZE),
            ssid: RefCell::new(Some("kit-net".into())),
            trial: Cell::new(None),
            rolled_back: Cell::new(None),
            migrating: Cell::new(false),
            restarts: Cell::new(0),
            down: Cell::new(false),
            pressed: Cell::new(false),
            press_at: Cell::new(None),
            log: RefCell::new(Vec::new()),
        });
        let net = MemNet::new();
        let image = firmware(VERSION, "dev", BUILD_TIME);
        let (boot, tasks) = Self::start(&shared, &net, image.clone());
        let td = Self {
            shared,
            net,
            boot,
            tasks: RefCell::new(tasks),
            image: RefCell::new(image),
            boots: Cell::new(1),
        };
        td.run_for(0);
        td
    }

    /// One boot: the state loaded from the storage as the firmware does at
    /// start, and the background tasks.
    fn start(shared: &Rc<Shared>, net: &MemNet, image: Vec<u8>) -> (Boot, Vec<Task>) {
        let hal = leak(hal::KitHal::new(shared.mem.clone()));
        let settings = leak(Settings::new());
        let login = leak(Login::new());
        let owners = leak(ownerkeys::Store::new(
            leak([Signer::Trusted.key_id()]),
            leak(["maker"]),
            leak([Signer::Trusted.key_id()]),
        ));
        let defs = leak(defs::Store::new(openebus_library::BASE));
        let values = leak(values::Store::new());
        let updater = leak(Updater::new(updates::Config {
            default_server: UPDATE_SERVER,
            default_channel: "dev",
            board: BOARD,
            user_agent: "kit/1",
            first_check_secs: 300,
            hour_secs: 3600,
        }));
        let mqtt = leak(mqtt::Client::new(mqtt::Config {
            origin_name: "kit",
            origin_version: "0",
        }));
        let ws = leak(ws::State::new());
        block_on(async {
            settings.load(hal).await;
            login.load(hal).await;
            owners.load(hal).await;
        });
        // as on the adapter: the records are read and the obsolete ones
        // erased before anything borrows from the partition, then the
        // bindings are bound against the library
        defs.init(hal);
        block_on(async {
            values.load(hal, defs).await;
            updater.load(hal).await;
            mqtt.load(hal).await;
        });
        let boot_id = u64::from_le_bytes(hal.random16()[..8].try_into().expect("8 bytes"));
        let bus = KitBus::default();
        let board = leak(BoardData {
            shared: shared.clone(),
            hal,
            defs,
            login,
            bus: bus.clone(),
            image,
            boot_id,
        });
        let dev: &'static Dev = leak(Device::new(
            Parts {
                settings,
                login,
                owners,
                defs,
                values,
                updater,
                mqtt,
                ws,
            },
            hal,
            KitBoard(board),
        ));
        let (n1, n2) = (net.clone(), net.clone());
        let tasks: Vec<Task> = alloc::vec![
            Box::pin(async move { updater.run(dev.ctx(), || n1.clone()).await }),
            Box::pin(async move {
                #[allow(unreachable_code)]
                {
                    let _: () = mqtt.run(hal, || n2.clone(), defs, values, MAC).await;
                }
            }),
        ];
        (
            Boot {
                dev,
                hal,
                settings,
                login,
                values,
                defs,
                bus,
            },
            tasks,
        )
    }

    // --- the device ---

    /// The device as the HTTP server sees it. Valid until the next
    /// [`Self::reboot`] (ask again after it).
    pub fn platform(&self) -> &'static Dev {
        self.boot.dev
    }

    /// Runs `f`'s future (a `Platform` call) to completion, together with
    /// the background tasks; time advances as needed. Panics if the device
    /// restarts meanwhile ([`Self::expect_restart`]) or the future can never
    /// complete.
    pub fn call<R, Fut: Future<Output = R>>(&self, f: impl FnOnce(&'static Dev) -> Fut) -> R {
        self.assert_running();
        let mut fut = core::pin::pin!(f(self.boot.dev));
        match self.drive(Some(fut.as_mut()), None) {
            Step::Done(r) => r,
            Step::Restarted => panic!("the device restarted: use expect_restart"),
            Step::Elapsed => unreachable!("no deadline"),
        }
    }

    /// Runs `f`'s future, which must end in a restart of the device (it
    /// is counted in [`Self::restarts`]). The boot is over afterwards:
    /// [`Self::reboot`] starts the next one.
    pub fn expect_restart<R, Fut: Future<Output = R>>(&self, f: impl FnOnce(&'static Dev) -> Fut) {
        self.assert_running();
        let mut fut = core::pin::pin!(f(self.boot.dev));
        match self.drive(Some(fut.as_mut()), None) {
            Step::Restarted => {}
            Step::Done(_) => panic!("expected a restart, but the call returned"),
            Step::Elapsed => unreachable!("no deadline"),
        }
    }

    /// Sends `request` through the server's routing ([`server::handle`]) on
    /// an in-memory connection and returns the answer. For what the
    /// route decides and the `Platform` does not: that a confirmation waits
    /// for the button, that a request that restarts the device answers
    /// first, that a trial refuses it.
    pub fn request(&self, request: &Request) -> Reply {
        let conn = MemConn::with_input(&request.to_bytes());
        let mut c = conn.clone();
        self.call(|p| async move { server::handle(&mut c, p).await });
        Reply::parse(&conn.output())
    }

    /// Like [`Self::request`], for a request that ends in a restart of the
    /// device: the answer it sent before.
    pub fn request_restart(&self, request: &Request) -> Reply {
        let conn = MemConn::with_input(&request.to_bytes());
        let mut c = conn.clone();
        self.expect_restart(|p| async move { server::handle(&mut c, p).await });
        Reply::parse(&conn.output())
    }

    /// Runs the background tasks while the clock advances by `ms`
    /// (exactly), then returns. Also returns, with the boot over, when the
    /// device restarts ([`Self::restarts`]).
    pub fn run_for(&self, ms: u64) {
        self.assert_running();
        let until = self.boot.hal.now_ms() + ms;
        match self.drive::<()>(None, Some(until)) {
            Step::Done(()) | Step::Elapsed | Step::Restarted => {}
        }
    }

    /// Moves the clock without running anything.
    pub fn advance_ms(&self, ms: u64) {
        self.shared.mem.advance_ms(ms);
    }

    /// The fake clock (milliseconds; it keeps running over reboots).
    pub fn now_ms(&self) -> u64 {
        self.shared.mem.now_ms()
    }

    /// How often the device asked to restart so far.
    pub fn restarts(&self) -> u32 {
        self.shared.restarts.get()
    }

    /// The next boot: fresh state from what is stored, new tasks. See the
    /// [module](self) documentation.
    pub fn reboot(&mut self) {
        let shared = &self.shared;
        shared.mem.reboot();
        shared.mem.confirm_waiting.set(None);
        shared.down.set(false);
        shared.pressed.set(false);
        shared.press_at.set(None);
        if let Some(activated) = shared.slot.take_activated() {
            *self.image.borrow_mut() = activated;
        }
        self.tasks.borrow_mut().clear();
        let (boot, tasks) = Self::start(&self.shared, &self.net, self.image.borrow().clone());
        self.boot = boot;
        *self.tasks.borrow_mut() = tasks;
        self.boots.set(self.boots.get() + 1);
        self.run_for(0);
    }

    // --- the world around the device ---

    /// A telegram on the bus, in the replay's text format
    /// (`"30 08 50 22 cc0c00 / 5300"`: source, destination, command, data,
    /// `/` and the response), decoded into the values and sent to the
    /// WebSocket clients as the firmware's bus task does.
    pub fn telegram(&self, line: &str) {
        let t = replay::telegram(line, 0, self.boot.hal.now_ms());
        self.boot
            .values
            .on_telegram(self.boot.defs, &t, values::now_s(self.boot.hal));
        self.boot.bus.publish(FromDevice::Telegram(t));
    }

    /// Opens a WebSocket API connection (`GET /ws`). `session`: the session
    /// cookie of the upgrade request, `basic`: it had the right password by
    /// HTTP Basic. The server side is a task of the kit.
    pub fn websocket(&self, session: Option<crate::session::Id>, basic: bool) -> WsClient {
        let conn = MemConn::open();
        let mut server_side = conn.clone();
        let dev = self.boot.dev;
        self.tasks.borrow_mut().push(Box::pin(async move {
            Platform::<MemConn>::websocket(
                dev,
                &mut server_side,
                "dGhlIHNhbXBsZSBub25jZQ==",
                basic,
                session,
            )
            .await;
        }));
        let client = WsClient {
            conn,
            read: Cell::new(0),
        };
        self.run_for(0);
        client
    }

    /// The owner presses the button: confirms what waits for it (a new
    /// owner key, an upload), else a pending button login.
    pub fn press_button(&self) {
        if self.boot.hal.confirm_waiting_ms().is_some() {
            self.shared.pressed.set(true);
        } else {
            self.boot.login.press(self.boot.hal);
        }
    }

    /// The owner presses the button `ms` of fake time from now, while the
    /// kit runs something that waits (a request that needs the button).
    pub fn press_button_in(&self, ms: u64) {
        let at = self.now_ms() + ms;
        self.shared.press_at.set(Some(at));
        self.boot.hal.wake_at(at);
    }

    /// The board has a button (the default) or has none.
    pub fn set_button_present(&self, present: bool) {
        self.shared.mem.button.set(present);
    }

    /// A new firmware runs on trial, for this many more seconds (`None`:
    /// no trial).
    pub fn set_trial(&self, secs: Option<u64>) {
        self.shared.trial.set(secs);
    }

    /// The partition table is being migrated (or not).
    pub fn set_migrating(&self, migrating: bool) {
        self.shared.migrating.set(migrating);
    }

    /// The build time of the firmware that was rolled back last.
    pub fn set_rolled_back(&self, build_time: Option<u64>) {
        self.shared.rolled_back.set(build_time);
    }

    /// Storage writes fail (or work again).
    pub fn set_storage_failing(&self, failing: bool) {
        self.shared.mem.fail_writes.set(failing);
    }

    /// The text of `GET /api/log`.
    pub fn set_log(&self, text: &str) {
        *self.shared.log.borrow_mut() = text.as_bytes().to_vec();
    }

    /// The sending of the bus driver was confirmed to work (the TX pin is
    /// connected): switching sending on may be saved.
    pub fn confirm_tx(&self) {
        block_on(self.boot.settings.confirm_tx(self.boot.hal));
    }

    /// The network: serve the update server or act as a MQTT broker, look at
    /// what the device sent.
    pub fn net(&self) -> &MemNet {
        &self.net
    }

    /// The inactive app slot: what an update wrote.
    pub fn slot(&self) -> &Rc<MemSlot> {
        &self.shared.slot
    }

    /// The storage ("flash") as observations: stored text, bytes, words,
    /// the used sectors of the `defs` partition.
    pub fn mem(&self) -> &Mem {
        &self.shared.mem
    }

    /// The decoded values as `GET /api/values` answers them (`categories`,
    /// `devices`, `values`), for the language `en`.
    pub fn values_json(&self) -> serde_json::Value {
        let p = self.platform();
        let mut text = Platform::<MemConn>::values_head_json(p, "en");
        let mut index = 0;
        while let Some(value) = Platform::<MemConn>::value_json(p, index, "en") {
            if index > 0 {
                text.push(',');
            }
            text.push_str(&value);
            index += 1;
        }
        text.push_str("]}");
        serde_json::from_str(&text).expect("the values are JSON")
    }

    /// The send requests WebSocket clients made on the bus.
    pub fn bus_requests(&self) -> Vec<crate::api::SendRequest> {
        self.boot.bus.requests()
    }

    /// How many WebSocket sessions are open.
    pub fn bus_sessions(&self) -> usize {
        self.boot.bus.sessions()
    }

    /// Serves `image` as the update of its channel: the manifest and the
    /// file at [`MANIFEST_PATH`] and [`FIRMWARE_PATH`] (for the `dev`
    /// channel).
    pub fn offer_firmware(&self, image: &[u8]) {
        self.net.serve(MANIFEST_PATH, &manifest(image, "dev"));
        self.net.serve(FIRMWARE_PATH, image);
    }

    /// Serves the list of device types of the update server.
    pub fn offer_catalog(&self, types: &[(&str, &str)]) {
        let types: Vec<_> = types
            .iter()
            .map(|(name, title)| serde_json::json!({"name": name, "title": title}))
            .collect();
        let index = serde_json::json!({"version": 1, "types": types});
        self.net.serve(
            "/updates/definitions/v1/index.json",
            index.to_string().as_bytes(),
        );
    }

    /// Serves the definition file of device type `name` (signed or not).
    pub fn offer_definition(&self, name: &str, file: &[u8]) {
        self.net
            .serve(&alloc::format!("/updates/definitions/v1/{name}.oedf"), file);
    }

    // --- the executor ---

    fn assert_running(&self) {
        assert!(
            !self.shared.down.get(),
            "the device restarted: call reboot() before using it again"
        );
    }

    /// Polls the foreground future `fg` and the tasks until `fg` is done,
    /// the device restarted, or (with `until`) the clock reached `until`.
    /// When nothing can make progress the clock advances to the next
    /// time something waits for.
    fn drive<R>(
        &self,
        mut fg: Option<Pin<&mut dyn Future<Output = R>>>,
        until: Option<u64>,
    ) -> Step<R> {
        let flag = Arc::new(Flag::default());
        let waker = Waker::from(flag.clone());
        let mut cx = Context::from_waker(&waker);
        let hal = self.boot.hal;
        for _ in 0..MAX_ROUNDS {
            flag.0.store(false, Ordering::SeqCst);
            // the owner's press is due
            if let Some(at) = self.shared.press_at.get()
                && hal.now_ms() >= at
            {
                self.shared.press_at.set(None);
                self.press_button();
            }
            if let Some(f) = fg.as_mut() {
                match poll(f.as_mut(), &mut cx) {
                    Err(Restart) => return Step::Restarted,
                    Ok(Poll::Ready(r)) => return Step::Done(r),
                    Ok(Poll::Pending) => {}
                }
            }
            let mut tasks = self.tasks.borrow_mut();
            let mut finished = Vec::new();
            for (i, task) in tasks.iter_mut().enumerate() {
                match poll(task.as_mut(), &mut cx) {
                    Err(Restart) => return Step::Restarted,
                    Ok(Poll::Ready(())) => finished.push(i),
                    Ok(Poll::Pending) => {}
                }
            }
            for i in finished.into_iter().rev() {
                drop(tasks.remove(i));
            }
            drop(tasks);
            if flag.0.load(Ordering::SeqCst) {
                continue;
            }
            // nothing can move: time goes on
            let now = hal.now_ms();
            let next = [hal.next_timer(), self.shared.press_at.get()]
                .into_iter()
                .flatten()
                .filter(|&t| t > now)
                .min();
            match (next, until) {
                (_, Some(u)) if now >= u => return Step::Elapsed,
                (Some(t), Some(u)) if t <= u => self.shared.mem.advance_ms(t - now),
                (_, Some(u)) => self.shared.mem.advance_ms(u - now),
                (Some(t), None) => self.shared.mem.advance_ms(t - now),
                (None, None) => panic!("the call never completes: nothing runs and nothing waits"),
            }
        }
        panic!("the device does not settle ({MAX_ROUNDS} rounds)");
    }
}

/// The device asked to restart.
struct Restart;

/// Polls `fut`; a restart of the device (the panic of the fake board) is
/// the error, any other panic goes on.
fn poll<T>(
    fut: Pin<&mut (impl Future<Output = T> + ?Sized)>,
    cx: &mut Context<'_>,
) -> Result<Poll<T>, Restart> {
    match catch_unwind(AssertUnwindSafe(|| fut.poll(cx))) {
        Ok(p) => Ok(p),
        Err(payload) if payload.is::<RestartRequested>() => Err(Restart),
        Err(payload) => resume_unwind(payload),
    }
}
