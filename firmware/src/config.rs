//! Device settings: the state and logic are `openebus_device::config`; here
//! the instance, and the NVS handle shared with the WiFi setup.

use core::cell::Cell;

use critical_section::Mutex;
use esp_hal_wifimanager::Nvs;
use openebus_api::{Config, ConfigUpdate, ErrorCode};
use openebus_device::config::Settings;

use crate::hal::Esp;

static SETTINGS: Settings = Settings::new();
static NVS: Mutex<Cell<Option<&'static Nvs>>> = Mutex::new(Cell::new(None));

/// Signalled with the new settings after every change.
pub fn changed() -> &'static embassy_sync::signal::Signal<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    Config,
> {
    &SETTINGS.changed
}

/// The settings storage (shared with the WiFi setup), if available.
pub fn nvs() -> Option<&'static Nvs> {
    critical_section::with(|cs| NVS.borrow(cs).get())
}

/// The current settings.
pub fn get() -> Config {
    SETTINGS.get()
}

/// Loads the settings from NVS.
pub async fn load(nvs: Option<&'static Nvs>) {
    critical_section::with(|cs| NVS.borrow(cs).set(nvs));
    SETTINGS.load(&Esp).await;
}

/// Validates, applies and persists `update`; see [`Settings::update`].
pub async fn update(update: &ConfigUpdate) -> Result<Config, ErrorCode> {
    SETTINGS.update(&Esp, update).await
}

/// The bus works with the TX pin connected: save sending as enabled.
pub async fn confirm_tx() {
    SETTINGS.confirm_tx(&Esp).await;
}

/// The TX pin held the bus down: switch sending off and save that.
pub async fn tx_failed() -> Config {
    SETTINGS.tx_failed(&Esp).await
}
