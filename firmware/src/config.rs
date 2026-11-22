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
/// Sending may be saved as enabled: the bus driver confirmed that the bus
/// works with the TX pin connected (or it was saved as enabled before).
static TX_CONFIRMED: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));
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
        critical_section::with(|cs| {
            CURRENT.borrow(cs).set(config);
            TX_CONFIRMED.borrow(cs).set(config.tx_enabled);
        });
    }
    info!("settings: {:?}", get());
}

/// Validates, applies and persists `update`. Sending switched on is saved
/// only once the bus driver confirms it ([`confirm_tx`]): until then a
/// restart switches it off again.
pub async fn update(update: &ConfigUpdate) -> Result<Config, ErrorCode> {
    let new = get().apply(update)?;
    critical_section::with(|cs| {
        CURRENT.borrow(cs).set(new);
        if !new.tx_enabled {
            TX_CONFIRMED.borrow(cs).set(false);
        }
    });
    save().await;
    info!("settings changed: {new:?}");
    CHANGED.signal(new);
    Ok(new)
}

/// Saves the current settings; sending only as enabled once confirmed.
async fn save() {
    let (mut config, confirmed) =
        critical_section::with(|cs| (CURRENT.borrow(cs).get(), TX_CONFIRMED.borrow(cs).get()));
    config.tx_enabled &= confirmed;
    if let Some(nvs) = nvs() {
        let _ = settings::save(&NvsStore(nvs), &config).await;
    }
}

/// The bus works with the TX pin connected: save sending as enabled.
pub async fn confirm_tx() {
    critical_section::with(|cs| TX_CONFIRMED.borrow(cs).set(true));
    save().await;
}

/// The TX pin held the bus down: switch sending off and save that.
pub async fn tx_failed() -> Config {
    let config = critical_section::with(|cs| {
        let mut config = CURRENT.borrow(cs).get();
        config.tx_enabled = false;
        CURRENT.borrow(cs).set(config);
        TX_CONFIRMED.borrow(cs).set(false);
        config
    });
    save().await;
    config
}
