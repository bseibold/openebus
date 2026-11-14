//! Loading and saving the device settings.

use openebus_api::{Byte, Config, ConfigUpdate};

/// Settings after installation: listen only, lowest-priority master address.
pub const DEFAULT: Config = Config {
    address: Byte(0xFF),
    tx_enabled: false,
    lockout: 3,
    retries: 3,
};

/// The stored values (one byte each).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Setting {
    Address,
    TxEnabled,
    Lockout,
    Retries,
}

/// A value could not be stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreError;

impl core::fmt::Display for StoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("setting could not be stored")
    }
}

/// Persistent key-value storage (NVS on the device).
#[allow(async_fn_in_trait, reason = "used with concrete types only")]
pub trait SettingsStore {
    async fn get(&self, setting: Setting) -> Option<u8>;
    async fn set(&self, setting: Setting, value: u8) -> Result<(), StoreError>;
}

/// Loads the settings; missing values keep their defaults, invalid stored
/// values reset everything to the defaults.
pub async fn load(store: &impl SettingsStore) -> Config {
    let stored = ConfigUpdate {
        address: store.get(Setting::Address).await.map(Byte),
        tx_enabled: store.get(Setting::TxEnabled).await.map(|v| v != 0),
        lockout: store.get(Setting::Lockout).await,
        retries: store.get(Setting::Retries).await,
    };
    DEFAULT.apply(&stored).unwrap_or_else(|e| {
        log::warn!("stored settings invalid ({e}), using defaults");
        DEFAULT
    })
}

/// Saves all settings; continues after a failed value and reports it.
pub async fn save(store: &impl SettingsStore, config: &Config) -> Result<(), StoreError> {
    let results = [
        store.set(Setting::Address, config.address.0).await,
        store
            .set(Setting::TxEnabled, u8::from(config.tx_enabled))
            .await,
        store.set(Setting::Lockout, config.lockout).await,
        store.set(Setting::Retries, config.retries).await,
    ];
    results.into_iter().collect()
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::cell::RefCell;
    use std::collections::HashMap;

    use embassy_futures::block_on;

    use super::*;

    #[derive(Default)]
    struct MemStore {
        values: RefCell<HashMap<Setting, u8>>,
        fail: Option<Setting>,
    }

    impl SettingsStore for MemStore {
        async fn get(&self, setting: Setting) -> Option<u8> {
            self.values.borrow().get(&setting).copied()
        }
        async fn set(&self, setting: Setting, value: u8) -> Result<(), StoreError> {
            if self.fail == Some(setting) {
                return Err(StoreError);
            }
            self.values.borrow_mut().insert(setting, value);
            Ok(())
        }
    }

    #[test]
    fn empty_store_gives_defaults() {
        assert_eq!(block_on(load(&MemStore::default())), DEFAULT);
    }

    #[test]
    fn round_trip() {
        let store = MemStore::default();
        let config = Config {
            address: Byte(0x31),
            tx_enabled: true,
            lockout: 5,
            retries: 1,
        };
        block_on(save(&store, &config)).unwrap();
        assert_eq!(block_on(load(&store)), config);
    }

    #[test]
    fn partial_store() {
        let store = MemStore::default();
        store.values.borrow_mut().insert(Setting::TxEnabled, 1);
        let config = block_on(load(&store));
        assert!(config.tx_enabled);
        assert_eq!(config.address, DEFAULT.address);
    }

    #[test]
    fn invalid_stored_value_resets() {
        let store = MemStore::default();
        store.values.borrow_mut().insert(Setting::TxEnabled, 1);
        store.values.borrow_mut().insert(Setting::Address, 0x08); // not a master
        assert_eq!(block_on(load(&store)), DEFAULT);
    }

    #[test]
    fn save_reports_failure_but_saves_the_rest() {
        let store = MemStore {
            fail: Some(Setting::Lockout),
            ..Default::default()
        };
        let config = Config {
            retries: 7,
            ..DEFAULT
        };
        assert_eq!(block_on(save(&store, &config)), Err(StoreError));
        assert_eq!(store.values.borrow().get(&Setting::Retries), Some(&7));
    }
}
