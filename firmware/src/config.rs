//! Device settings: current value, change notification, NVS storage.
//! Loading/saving logic: `openebus_device::config`.

use core::cell::Cell;

use critical_section::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use esp_hal_wifimanager::{Key, Nvs};
use log::{info, warn};
use openebus_api::{Config, ConfigUpdate, ErrorCode};
use openebus_device::config::{self as settings, DEFAULT, Setting, SettingsStore, StoreError};

static CURRENT: Mutex<Cell<Config>> = Mutex::new(Cell::new(DEFAULT));
static NVS: Mutex<Cell<Option<&'static Nvs>>> = Mutex::new(Cell::new(None));

/// Signalled with the new settings after every change.
pub static CHANGED: Signal<CriticalSectionRawMutex, Config> = Signal::new();

/// NVS keys (in esp-hal-wifimanager's namespace).
fn key(setting: Setting) -> Key {
    match setting {
        Setting::Address => Key::from_str("oe_address"),
        Setting::TxEnabled => Key::from_str("oe_tx_enabled"),
        Setting::Lockout => Key::from_str("oe_lockout"),
        Setting::Retries => Key::from_str("oe_retries"),
    }
}

struct NvsStore(&'static Nvs);

impl SettingsStore for NvsStore {
    async fn get(&self, setting: Setting) -> Option<u8> {
        self.0.get::<u8>(&key(setting)).await.ok()
    }

    async fn set(&self, setting: Setting, value: u8) -> Result<(), StoreError> {
        self.0.set(&key(setting), value).await.map_err(|e| {
            warn!("could not save {setting:?}: {e}");
            StoreError
        })
    }
}

/// The settings storage (shared with the WiFi setup), if available.
pub fn nvs() -> Option<&'static Nvs> {
    critical_section::with(|cs| NVS.borrow(cs).get())
}

/// The current settings.
pub fn get() -> Config {
    critical_section::with(|cs| CURRENT.borrow(cs).get())
}

/// Loads the settings from NVS.
pub async fn load(nvs: Option<&'static Nvs>) {
    critical_section::with(|cs| NVS.borrow(cs).set(nvs));
    if let Some(nvs) = nvs {
        let config = settings::load(&NvsStore(nvs)).await;
        critical_section::with(|cs| CURRENT.borrow(cs).set(config));
    }
    info!("settings: {:?}", get());
}

/// Validates, applies and persists `update`.
pub async fn update(update: &ConfigUpdate) -> Result<Config, ErrorCode> {
    let new = get().apply(update)?;
    critical_section::with(|cs| CURRENT.borrow(cs).set(new));
    if let Some(nvs) = critical_section::with(|cs| NVS.borrow(cs).get()) {
        let _ = settings::save(&NvsStore(nvs), &new).await;
    }
    info!("settings changed: {new:?}");
    CHANGED.signal(new);
    Ok(new)
}
