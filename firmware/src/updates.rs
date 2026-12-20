//! Automatic firmware updates from a server (`docs/updates.md`): the
//! settings, the minimal HTTP/1.1 client, the download and the periodic task
//! are `openebus_device::updates::Updater` (on the HAL). Here: the build's
//! constants, the instance, what the device crate asks of the device
//! ([`Device`]: the OTA slot, the trial, the bus activity) and the task.
//!
//! The client goes through [`crate::hal::Net`], which opens a TCP socket
//! (`http://`) and, with the `tls` feature, a TLS 1.3 session over it
//! (`https://`, no certificate verification: the images are signed).

use embassy_net::Stack;
use esp_hal_wifimanager::WifiManager;
use openebus_device::updates::{Config, Updater};

use crate::hal::{Esp, Net};
use crate::{board, http};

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

/// The updater, for the device (`openebus_device::device`).
pub fn updater() -> &'static Updater {
    &UPDATER
}

/// Loads the settings; call once at boot, after [`crate::config::load`].
pub async fn load() {
    UPDATER.load(&Esp).await;
}

/// The update task is checking or installing.
pub fn busy() -> bool {
    UPDATER.busy()
}

/// The periodic check (first a few minutes after boot, then every
/// `interval_h` plus up to 10 %), and the commands of the web interface.
#[embassy_executor::task]
pub async fn run(stack: Stack<'static>, wifi: &'static WifiManager) {
    let device = http::device(wifi);
    UPDATER.run(device.ctx(), || Net::new(stack)).await;
}
