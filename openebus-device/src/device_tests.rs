//! The generic [`Device`] with the in-memory HAL and a fake [`Board`].

extern crate std;

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::Cell;
use core::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};

use embassy_futures::block_on;
use embedded_io_async::{ErrorType, Read, Write};
use openebus_api::{Byte, FromDevice};

use super::*;
use crate::api::SendRequest;
use crate::defs::fixtures as defs_fixtures;
use crate::hal::Clock;
use crate::hal::mem::{Mem, MemSink, MemSlot};
use crate::mqtt::MqttSettingsUpdate;
use crate::ota::OtaError;
use crate::updates::{Config as UpdatesConfig, Host};
use crate::ws::{Bus, BusSession, Incoming, OpenError};

/// A connection nobody reads or writes.
struct NoConn;

impl ErrorType for NoConn {
    type Error = Infallible;
}

impl Read for NoConn {
    async fn read(&mut self, _buf: &mut [u8]) -> Result<usize, Infallible> {
        Ok(0)
    }
}

impl Write for NoConn {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        Ok(buf.len())
    }
    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Connection for NoConn {
    fn set_keep_alive(&mut self, _secs: Option<u64>) {}
    fn set_timeout(&mut self, _secs: Option<u64>) {}
    fn peer(&self) -> impl core::fmt::Debug {
        "test"
    }
    async fn readable(&mut self) {}
    fn is_open(&self) -> bool {
        true
    }
    async fn read_until(
        &mut self,
        buf: &mut [u8],
        _deadline_ms: u64,
    ) -> Option<Result<usize, Infallible>> {
        Some(self.read(buf).await)
    }
    async fn close(&mut self) {}
}

struct NoBus;
struct NoSession;

impl BusSession for NoSession {
    async fn next(&mut self) -> Incoming {
        core::future::pending().await
    }
}

impl Bus for NoBus {
    type Session = NoSession;
    const MAX_CLIENTS: usize = 1;
    fn open(&self, _conn: u32) -> Result<NoSession, OpenError> {
        Ok(NoSession)
    }
    fn request(&self, _request: SendRequest) -> bool {
        false
    }
    fn broadcast(&self, _msg: FromDevice) {}
    fn signal(&self) -> bool {
        true
    }
}

struct Press;

impl Confirm for Press {
    fn claim(&mut self) -> Result<(), OtaError> {
        Ok(())
    }
    async fn wait(self) -> Result<(), OtaError> {
        Ok(())
    }
}

/// The device-specific part: fixed answers, records what was asked.
#[derive(Default)]
struct Fake {
    trial: Cell<Option<u64>>,
    migrating: Cell<bool>,
    restarted: Cell<bool>,
    button_logins: Cell<u32>,
}

impl Board for &Fake {
    type Confirm = Press;
    type Sink = MemSink;
    type Bus = NoBus;

    fn bus(&self) -> &NoBus {
        &NoBus
    }

    fn identity(&self) -> (&str, &str) {
        ("9.9.9", "fake-board")
    }

    fn info(&self) -> BoardInfo<'_> {
        BoardInfo {
            version: "9.9.9",
            commit: "abc1234",
            build: "20260101-000000",
            board: "fake-board",
            board_id: "fake",
            channel: "dev",
            dirty: false,
            build_time: 1_767_225_600,
            secure_version: 3,
            signature: SignatureStatus::Unsigned,
            secure_boot: SecureBootState::off(),
            chip_signed: None,
            boot_id: 42,
            ip: Ipv4Addr::new(10, 1, 2, 3),
            rssi: Some(-50),
            free_heap: 1000,
            heap_total: 2000,
            heap_peak: 1500,
            stack_total: 0,
            stack_peak: 0,
            ram_total: 4000,
            image_size: Some(1234),
            slot_size: Some(5678),
            flash_size: 4096,
            tx_rest_ok: None,
            bus: DriverStats::default(),
            losses: Losses::default(),
            arbitration: ArbitrationStats::new(),
            log_port: 0,
            rollback: RollbackStatus::default(),
        }
    }

    fn ssid(&self) -> Option<String> {
        Some("fake-net".into())
    }
    async fn save_wifi(&self, _ssid: &str, _password: &str) -> Result<(), &'static str> {
        Ok(())
    }
    async fn forget_wifi(&self) -> Result<(), &'static str> {
        Ok(())
    }
    async fn factory_reset(&self, _keep_wifi: bool) -> Result<(), &'static str> {
        Ok(())
    }
    async fn restart(&self) -> ! {
        self.restarted.set(true);
        panic!("restart");
    }
    fn trial_remaining(&self) -> Option<u64> {
        self.trial.get()
    }
    async fn dismiss_rollback(&self) {}
    fn rolled_back(&self) -> Option<u64> {
        Some(7)
    }
    fn migrating(&self) -> bool {
        self.migrating.get()
    }
    fn confirm(&self, _what: &'static str) -> Press {
        Press
    }
    fn button_login_started(&self) {
        self.button_logins.set(self.button_logins.get() + 1);
    }
    fn file(&self, _path: &str) -> Option<&'static File> {
        None
    }
    fn open_sink(&self) -> Option<MemSink> {
        MemSlot::new(0x1000).open()
    }
    fn running<'a>(
        &'a self,
        _trusted: &'a [[u8; 32]],
        _secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a> {
        unimplemented!("not needed here")
    }
    fn secure_boot(&self) -> Option<SecureBootState> {
        None
    }
    fn heap_free(&self) -> usize {
        1000
    }
}

impl BoardConn<NoConn> for &Fake {
    async fn write_log(&self, _conn: &mut NoConn) -> Result<(), Infallible> {
        Ok(())
    }
    async fn firmware_upload(&self, _conn: &mut NoConn, _p: Option<OtaParams>, _i: &[u8]) {}
}

/// The state of a device, on a [`Mem`].
struct Rig {
    hal: Mem,
    fake: Fake,
    settings: Settings,
    login: Login,
    owners: ownerkeys::Store,
    defs: defs::Store,
    values: values::Store,
    updater: Updater,
    mqtt: mqtt::Client,
    ws: ws::State,
}

impl Rig {
    fn new() -> Self {
        let keys: &'static [[u8; 32]] = Box::leak(Box::new([[1u8; 32]]));
        let names: &'static [&'static str] = Box::leak(Box::new(["maker"]));
        let hal = Mem::new();
        let defs = defs::Store::new(defs_fixtures::base());
        defs.init(&hal);
        Self {
            hal,
            fake: Fake::default(),
            settings: Settings::new(),
            login: Login::new(),
            owners: ownerkeys::Store::new(keys, names, keys),
            defs,
            values: values::Store::new(),
            updater: Updater::new(UpdatesConfig {
                default_server: "http://updates.test",
                default_channel: "dev",
                board: "fake",
                user_agent: "test/1",
                first_check_secs: 300,
                hour_secs: 3600,
            }),
            mqtt: mqtt::Client::new(mqtt::Config {
                origin_name: "test",
                origin_version: "0",
            }),
            ws: ws::State::new(),
        }
    }

    fn device(&self) -> Device<'_, Mem, &Fake> {
        Device::new(
            Parts {
                settings: &self.settings,
                login: &self.login,
                owners: &self.owners,
                defs: &self.defs,
                values: &self.values,
                updater: &self.updater,
                mqtt: &self.mqtt,
                ws: &self.ws,
            },
            &self.hal,
            &self.fake,
        )
    }
}

fn device(name: &str, address: u8, device_type: Option<&str>) -> DeviceSetting {
    DeviceSetting {
        address: Byte(address),
        name: name.to_string(),
        device_type: device_type.map(String::from),
    }
}

/// `Platform` methods by name: the device also is a `ws::Host` and an
/// `updates::Host`, whose methods share names.
fn platform<'a>(rig: &'a Rig) -> impl Platform<NoConn> + 'a {
    rig.device()
}

#[test]
fn device_errors_map_to_server_errors() {
    let rig = Rig::new();
    let p = platform(&rig);

    let invalid = block_on(p.set_devices(&[device("a b", 8, None)]));
    assert_eq!(
        invalid,
        Err(SaveError::Invalid(DevicesError::Name("a b".into())))
    );
    let duplicate = block_on(p.set_devices(&[device("a", 8, None), device("b", 8, None)]));
    assert_eq!(
        duplicate,
        Err(SaveError::Invalid(DevicesError::Duplicate(8)))
    );

    rig.hal.fail_writes.set(true);
    assert_eq!(
        block_on(p.set_devices(&[device("a", 8, None)])),
        Err(SaveError::Storage)
    );
    rig.hal.fail_writes.set(false);
    assert_eq!(block_on(p.set_devices(&[device("a", 8, None)])), Ok(()));
    assert_eq!(p.devices(), [device("a", 8, None)]);
}

#[test]
fn mqtt_errors_map_to_server_errors() {
    let rig = Rig::new();
    let p = platform(&rig);
    let update = |json: &str| serde_json::from_str::<MqttSettingsUpdate>(json).unwrap();

    assert!(matches!(
        block_on(p.set_mqtt(&update(r#"{"port":0}"#))),
        Err(SaveError::Invalid(MqttSettingsError::Port))
    ));
    rig.hal.fail_writes.set(true);
    assert!(matches!(
        block_on(p.set_mqtt(&update(r#"{"port":1884}"#))),
        Err(SaveError::Storage)
    ));
    rig.hal.fail_writes.set(false);
    let status = block_on(p.set_mqtt(&update(r#"{"port":1884}"#))).unwrap();
    assert_eq!(status.port, 1884);
}

#[test]
fn button_login_error_maps_and_skips_the_hook() {
    let rig = Rig::new();
    let p = platform(&rig);
    // no password: nothing to log in to, and the board is not told
    assert_eq!(
        p.start_button_login().err(),
        Some(ButtonLoginError::NoPassword)
    );
    assert_eq!(rig.fake.button_logins.get(), 0);
}

#[test]
fn set_devices_downloads_missing_types() {
    let rig = Rig::new();
    let p = platform(&rig);
    // a type that is not installed: the download is queued (busy now)
    block_on(p.set_devices(&[device("boiler", 8, Some("wolf/cha"))])).unwrap();
    assert_eq!(
        p.download_definitions(Vec::from([String::from("wolf/cha")])),
        Err(RequestError::Busy)
    );
}

#[test]
fn set_devices_without_missing_types_downloads_nothing() {
    let rig = Rig::new();
    let p = platform(&rig);
    block_on(p.set_devices(&[device("boiler", 8, None)])).unwrap();
    assert_eq!(
        p.download_definitions(Vec::from([String::from("wolf/cha")])),
        Ok(())
    );
}

#[test]
fn status_is_assembled_from_the_board_and_the_state() {
    let rig = Rig::new();
    rig.hal.advance_ms(75_000);
    let p = platform(&rig);
    p.with_status(|info| {
        // from the board
        assert_eq!(info.version, "9.9.9");
        assert_eq!(info.board, "fake-board");
        assert_eq!(info.boot_id, 42);
        assert_eq!(info.image_size, Some(1234));
        assert_eq!(info.secure_version, 3);
        // from the device: clock, keys, settings, updates
        assert_eq!(info.uptime_secs, 75);
        assert_eq!(info.trusted_names[0], "maker");
        assert_eq!(info.trusted_keys[0], [1u8; 32]);
        assert_eq!(info.config, rig.settings.get());
        assert_eq!(info.updates, rig.updater.status());
    });
    assert_eq!(p.ssid().as_deref(), Some("fake-net"));
    assert_eq!(p.builtin_key_names(), ["maker"]);
}

#[test]
fn definition_install_waits_for_a_migration() {
    let rig = Rig::new();
    rig.fake.migrating.set(true);
    let p = platform(&rig);
    let refused =
        block_on(p.install_definition(&defs_fixtures::device_image("wolf/cha", "Wolf CHA")));
    assert_eq!(
        refused.err().as_deref(),
        Some("the partition table is being migrated, try again later")
    );
}

#[test]
fn updater_asks_the_board() {
    let rig = Rig::new();
    let d = rig.device();
    rig.fake.trial.set(Some(30));
    assert_eq!(Host::trial_remaining(&d), Some(30));
    assert_eq!(Host::rolled_back(&d), Some(7));
    assert!(Host::open_sink(&d).is_some());
    assert_eq!(Host::heap_free(&d), 1000);
    assert_eq!(Host::last_client_send_secs(&d), None);
    // no install while a trial runs
    assert_eq!(
        Platform::<NoConn>::install_update(&d),
        Err(RequestError::Trial(30))
    );
}

#[test]
fn restart_gives_the_answer_time_to_leave() {
    let rig = Rig::new();
    let p = platform(&rig);
    let before = Clock::now_ms(&rig.hal);
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        block_on(p.restart());
    }));
    assert!(crashed.is_err());
    assert!(rig.fake.restarted.get());
    assert!(Clock::now_ms(&rig.hal) >= before + 200);
}

#[test]
fn ws_host_is_the_device() {
    let rig = Rig::new();
    let d = rig.device();
    assert_eq!(ws::Host::identity(&d), ("9.9.9", "fake-board"));
    assert!(!ws::Host::password_set(&d));
    assert_eq!(ws::Host::config(&d), rig.settings.get());
}
