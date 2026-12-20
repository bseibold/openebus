//! Automatic firmware updates from a server (`docs/updates.md`): the
//! settings, the minimal HTTP/1.1 client, the download and the periodic task
//! are `openebus_device::updates::Updater` (on the HAL). Here: the build's
//! constants, the instance, what the device crate asks of the device
//! ([`Device`]: the OTA slot, the trial, the bus activity) and the task.
//!
//! The client goes through [`crate::hal::Net`], which opens a TCP socket
//! (`http://`) and, with the `tls` feature, a TLS 1.3 session over it
//! (`https://`, no certificate verification: the images are signed).

use alloc::string::String;
use alloc::vec::Vec;

use embassy_net::Stack;
use log::warn;
use openebus_device::ota::Running;
use openebus_device::secureboot::SecureBootState;
use openebus_device::updates::{Config, Ctx, Host, SettingsUpdate, Updater, UpdatesStatus};

use crate::hal::{Esp, Net};
use crate::{board, http, ws};

pub use openebus_device::server::RequestError;

/// Default server of this build (`OPENEBUS_UPDATE_SERVER`, empty = none).
pub const DEFAULT_SERVER: &str = env!("OPENEBUS_UPDATE_SERVER");
/// Default channel: the build's.
pub const DEFAULT_CHANNEL: &str = env!("OPENEBUS_CHANNEL");

const fn parse_secs(s: &str) -> u64 {
    let b = s.as_bytes();
    let mut i = 0;
    let mut n = 0u64;
    while i < b.len() {
        n = n * 10 + (b[i] - b'0') as u64;
        i += 1;
    }
    n
}

const CONFIG: Config = Config {
    default_server: DEFAULT_SERVER,
    default_channel: DEFAULT_CHANNEL,
    board: board::ID,
    user_agent: concat!("openebus-firmware/", env!("OPENEBUS_VERSION")),
    // `OPENEBUS_UPDATE_FIRST_CHECK_SECS`, default 5 min
    first_check_secs: parse_secs(env!("OPENEBUS_UPDATE_FIRST_CHECK_SECS")),
    // `OPENEBUS_UPDATE_HOUR_SECS`, default 3600; only smaller for testing
    hour_secs: parse_secs(env!("OPENEBUS_UPDATE_HOUR_SECS")),
};

static UPDATER: Updater = Updater::new(CONFIG);

/// The device as the updater sees it.
struct Device;

impl Host for Device {
    type Sink = http::FlashSink;

    fn open_sink(&self) -> Option<http::FlashSink> {
        http::FlashSink::open()
            .map_err(|e| warn!("updates: OTA init failed: {e:?}"))
            .ok()
    }

    fn running<'a>(
        &'a self,
        trusted: &'a [[u8; 32]],
        secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a> {
        http::running_firmware(secure_boot, trusted)
    }

    fn secure_boot(&self) -> Option<SecureBootState> {
        crate::secure_boot::enforced()
    }

    fn rolled_back(&self) -> Option<u64> {
        crate::rollback::rolled_back_build()
    }

    fn trial_remaining(&self) -> Option<u64> {
        crate::rollback::trial_remaining()
    }

    fn migrating(&self) -> bool {
        crate::migrate::busy()
    }

    fn last_client_send_secs(&self) -> Option<u64> {
        ws::last_client_send_secs()
    }

    fn heap_free(&self) -> usize {
        esp_alloc::HEAP.free()
    }

    async fn restart(&self) {
        crate::leds::restart().await;
    }
}

fn ctx() -> Ctx<'static, Esp, Device> {
    Ctx {
        hal: &Esp,
        host: &Device,
        defs: crate::defs::store(),
        values: crate::values::store(),
        owners: crate::trust::store(),
    }
}

/// The settings and state for `GET /api/updates` and the status.
pub fn status() -> UpdatesStatus {
    UPDATER.status()
}

/// Loads the settings; call once at boot, after [`crate::config::load`].
pub async fn load() {
    UPDATER.load(&Esp).await;
}

/// Validates, saves and applies new settings (`POST /api/updates`).
pub async fn set_settings(update: &SettingsUpdate) -> Result<UpdatesStatus, String> {
    UPDATER.set_settings(&Esp, update).await
}

/// The update task is checking or installing.
pub fn busy() -> bool {
    UPDATER.busy()
}

/// `POST /api/updates/check`: asks the server and returns the new status.
pub async fn check_now() -> Result<UpdatesStatus, RequestError> {
    UPDATER.check_now(&Esp).await
}

/// `POST /api/updates/install`: installs the offered update (checking first
/// if none is known); returns at once, the status shows the progress.
pub fn install_now() -> Result<(), RequestError> {
    UPDATER.install_now(&Device)
}

/// Downloads and installs device definitions from the update server (in
/// the background; `GET /api/definitions` shows the result).
pub fn definitions_now(types: Vec<String>) -> Result<(), RequestError> {
    UPDATER.definitions_now(types)
}

/// Fetches the list of device types the update server offers
/// (`<server>/definitions/v1/index.json`) into `defs`; waits for it.
pub async fn catalog_now() -> Result<(), RequestError> {
    UPDATER.catalog_now(&Esp).await
}

/// The periodic check (first a few minutes after boot, then every
/// `interval_h` plus up to 10 %), and the commands of the web interface.
#[embassy_executor::task]
pub async fn run(stack: Stack<'static>) {
    UPDATER.run(ctx(), || Net::new(stack)).await;
}
