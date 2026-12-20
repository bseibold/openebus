//! The device settings: current value, change notification, loading and
//! saving (through [`Storage`]).

use core::cell::Cell;

use critical_section::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use log::info;
use openebus_api::{Byte, Config, ConfigUpdate, ErrorCode};

pub use crate::hal::StoreError;
use crate::hal::{Key, Storage};

/// Settings after installation: listen only, lowest-priority master address.
pub const DEFAULT: Config = Config {
    address: Byte(0xFF),
    tx_enabled: false,
    lockout: 3,
    retries: 3,
};

/// Loads the settings; missing values keep their defaults, invalid stored
/// values reset everything to the defaults.
pub async fn load(store: &impl Storage) -> Config {
    let stored = ConfigUpdate {
        address: store.get_u8(Key::Address).await.map(Byte),
        tx_enabled: store.get_u8(Key::TxEnabled).await.map(|v| v != 0),
        lockout: store.get_u8(Key::Lockout).await,
        retries: store.get_u8(Key::Retries).await,
    };
    DEFAULT.apply(&stored).unwrap_or_else(|e| {
        log::warn!("stored settings invalid ({e}), using defaults");
        DEFAULT
    })
}

/// Saves all settings; continues after a failed value and reports it.
pub async fn save(store: &impl Storage, config: &Config) -> Result<(), StoreError> {
    let results = [
        store.set_u8(Key::Address, config.address.0).await,
        store
            .set_u8(Key::TxEnabled, u8::from(config.tx_enabled))
            .await,
        store.set_u8(Key::Lockout, config.lockout).await,
        store.set_u8(Key::Retries, config.retries).await,
    ];
    results.into_iter().collect()
}

/// The settings of the running device: the current value, whether sending
/// is confirmed, and the change notification.
pub struct Settings {
    current: Mutex<Cell<Config>>,
    /// Sending may be saved as enabled: the bus driver confirmed that the bus
    /// works with the TX pin connected (or it was saved as enabled before).
    tx_confirmed: Mutex<Cell<bool>>,
    /// Signalled with the new settings after every change.
    pub changed: Signal<CriticalSectionRawMutex, Config>,
}

impl Settings {
    pub const fn new() -> Self {
        Self {
            current: Mutex::new(Cell::new(DEFAULT)),
            tx_confirmed: Mutex::new(Cell::new(false)),
            changed: Signal::new(),
        }
    }

    /// The current settings.
    pub fn get(&self) -> Config {
        critical_section::with(|cs| self.current.borrow(cs).get())
    }

    /// Loads the settings from the storage.
    pub async fn load(&self, hal: &impl Storage) {
        let config = load(hal).await;
        critical_section::with(|cs| {
            self.current.borrow(cs).set(config);
            self.tx_confirmed.borrow(cs).set(config.tx_enabled);
        });
        info!("settings: {:?}", self.get());
    }

    /// Validates, applies and persists `update`. Sending switched on is saved
    /// only once the bus driver confirms it ([`Self::confirm_tx`]): until then
    /// a restart switches it off again.
    pub async fn update(
        &self,
        hal: &impl Storage,
        update: &ConfigUpdate,
    ) -> Result<Config, ErrorCode> {
        let new = self.get().apply(update)?;
        critical_section::with(|cs| {
            self.current.borrow(cs).set(new);
            if !new.tx_enabled {
                self.tx_confirmed.borrow(cs).set(false);
            }
        });
        self.save(hal).await;
        info!("settings changed: {new:?}");
        self.changed.signal(new);
        Ok(new)
    }

    /// Saves the current settings; sending only as enabled once confirmed.
    async fn save(&self, hal: &impl Storage) {
        let (mut config, confirmed) = critical_section::with(|cs| {
            (
                self.current.borrow(cs).get(),
                self.tx_confirmed.borrow(cs).get(),
            )
        });
        config.tx_enabled &= confirmed;
        if save(hal, &config).await.is_err() {
            log::warn!("settings could not be saved");
        }
    }

    /// The bus works with the TX pin connected: save sending as enabled.
    pub async fn confirm_tx(&self, hal: &impl Storage) {
        critical_section::with(|cs| self.tx_confirmed.borrow(cs).set(true));
        self.save(hal).await;
    }

    /// The TX pin held the bus down: switch sending off and save that.
    pub async fn tx_failed(&self, hal: &impl Storage) -> Config {
        let config = critical_section::with(|cs| {
            let mut config = self.current.borrow(cs).get();
            config.tx_enabled = false;
            self.current.borrow(cs).set(config);
            self.tx_confirmed.borrow(cs).set(false);
            config
        });
        self.save(hal).await;
        config
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use embassy_futures::block_on;

    use super::*;
    use crate::hal::mem::Mem;

    fn update(f: impl FnOnce(&mut ConfigUpdate)) -> ConfigUpdate {
        let mut u = ConfigUpdate::default();
        f(&mut u);
        u
    }

    #[test]
    fn empty_store_gives_defaults() {
        assert_eq!(block_on(load(&Mem::new())), DEFAULT);
    }

    #[test]
    fn round_trip() {
        let store = Mem::new();
        let config = Config {
            address: Byte(0x31),
            tx_enabled: true,
            lockout: 5,
            retries: 1,
        };
        block_on(save(&store, &config)).unwrap();
        assert_eq!(block_on(load(&store)), config);
        // one byte each, as before the HAL
        assert_eq!(store.byte(Key::Address), Some(0x31));
        assert_eq!(store.byte(Key::TxEnabled), Some(1));
    }

    #[test]
    fn partial_store() {
        let store = Mem::new();
        store.put_u8(Key::TxEnabled, 1);
        let config = block_on(load(&store));
        assert!(config.tx_enabled);
        assert_eq!(config.address, DEFAULT.address);
    }

    #[test]
    fn invalid_stored_value_resets() {
        let store = Mem::new();
        store.put_u8(Key::TxEnabled, 1);
        store.put_u8(Key::Address, 0x08); // not a master
        assert_eq!(block_on(load(&store)), DEFAULT);
    }

    #[test]
    fn save_reports_failure() {
        let store = Mem::new();
        store.fail_writes.set(true);
        let config = Config {
            retries: 7,
            ..DEFAULT
        };
        assert_eq!(block_on(save(&store, &config)), Err(StoreError));
    }

    #[test]
    fn settings_load_and_update() {
        let store = Mem::new();
        store.put_u8(Key::Retries, 5);
        let settings = Settings::new();
        assert_eq!(settings.get(), DEFAULT);
        block_on(settings.load(&store));
        assert_eq!(settings.get().retries, 5);
        let new = block_on(settings.update(&store, &update(|u| u.lockout = Some(7)))).unwrap();
        assert_eq!(new.lockout, 7);
        assert_eq!(settings.get(), new);
        assert_eq!(store.byte(Key::Lockout), Some(7));
        assert_eq!(block_on(settings.changed.wait()), new);
    }

    #[test]
    fn invalid_update_changes_nothing() {
        let store = Mem::new();
        let settings = Settings::new();
        let result = block_on(settings.update(&store, &update(|u| u.address = Some(Byte(0x08)))));
        assert!(result.is_err());
        assert_eq!(settings.get(), DEFAULT);
        assert_eq!(store.byte(Key::Address), None);
    }

    #[test]
    fn tx_saved_only_once_confirmed() {
        let store = Mem::new();
        let settings = Settings::new();
        let on = update(|u| u.tx_enabled = Some(true));
        let new = block_on(settings.update(&store, &on)).unwrap();
        assert!(new.tx_enabled);
        // running with sending on, but a restart would switch it off
        assert_eq!(store.byte(Key::TxEnabled), Some(0));
        block_on(settings.confirm_tx(&store));
        assert_eq!(store.byte(Key::TxEnabled), Some(1));
        // saved as enabled before: loaded as confirmed
        let again = Settings::new();
        block_on(again.load(&store));
        assert!(again.get().tx_enabled);
        block_on(again.update(&store, &update(|u| u.retries = Some(2)))).unwrap();
        assert_eq!(store.byte(Key::TxEnabled), Some(1));
    }

    #[test]
    fn tx_failed_switches_off_and_saves() {
        let store = Mem::new();
        let settings = Settings::new();
        block_on(settings.update(&store, &update(|u| u.tx_enabled = Some(true)))).unwrap();
        block_on(settings.confirm_tx(&store));
        let config = block_on(settings.tx_failed(&store));
        assert!(!config.tx_enabled);
        assert!(!settings.get().tx_enabled);
        assert_eq!(store.byte(Key::TxEnabled), Some(0));
        // a late confirmation after a switch-off needs a new one: update
        // re-enabling stays unsaved
        block_on(settings.update(&store, &update(|u| u.tx_enabled = Some(true)))).unwrap();
        assert_eq!(store.byte(Key::TxEnabled), Some(0));
    }

    #[test]
    fn storage_failure_keeps_running_settings() {
        let store = Mem::new();
        store.fail_writes.set(true);
        let settings = Settings::new();
        let new = block_on(settings.update(&store, &update(|u| u.retries = Some(1)))).unwrap();
        assert_eq!(new.retries, 1);
        assert_eq!(store.byte(Key::Retries), None);
    }
}
