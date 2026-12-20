//! The ESP32 implementation of the device logic's hardware traits
//! (`openebus_device::hal`): NVS storage, the system timer, the hardware RNG
//! and SHA accelerator, the board's button.

use alloc::string::String;

use embassy_time::{Instant, Timer};
use esp_hal_wifimanager::Key as NvsKey;
use log::warn;
use openebus_device::hal::{Button, Clock, Crypto, Key, Random, Storage, StoreError};

/// The ESP32 hardware (nothing to hold: everything is global).
#[derive(Debug, Clone, Copy, Default)]
pub struct Esp;

/// NVS keys (in esp-hal-wifimanager's namespace). They are part of the
/// on-flash format: existing adapters keep their settings.
fn nvs_key(key: Key) -> NvsKey {
    match key {
        Key::Address => NvsKey::from_str("oe_address"),
        Key::TxEnabled => NvsKey::from_str("oe_tx_enabled"),
        Key::Lockout => NvsKey::from_str("oe_lockout"),
        Key::Retries => NvsKey::from_str("oe_retries"),
        Key::WebPassword => NvsKey::from_str("oe_web_pass"),
        Key::AllowPlain => NvsKey::from_str("oe_allow_plain"),
        Key::OwnerKeys => NvsKey::from_str("oe_owner_keys"),
    }
}

impl Storage for Esp {
    async fn get_u8(&self, key: Key) -> Option<u8> {
        crate::config::nvs()?.get::<u8>(&nvs_key(key)).await.ok()
    }

    async fn set_u8(&self, key: Key, value: u8) -> Result<(), StoreError> {
        let nvs = crate::config::nvs().ok_or(StoreError)?;
        nvs.set(&nvs_key(key), value).await.map_err(|e| {
            warn!("could not save {key:?}: {e:?}");
            StoreError
        })
    }

    async fn get_str(&self, key: Key) -> Option<String> {
        crate::config::nvs()?
            .get::<String>(&nvs_key(key))
            .await
            .ok()
    }

    async fn set_str(&self, key: Key, value: &str) -> Result<(), StoreError> {
        let nvs = crate::config::nvs().ok_or(StoreError)?;
        nvs.set(&nvs_key(key), value).await.map_err(|e| {
            warn!("could not save {key:?}: {e:?}");
            StoreError
        })
    }

    async fn delete(&self, key: Key) -> Result<(), StoreError> {
        let nvs = crate::config::nvs().ok_or(StoreError)?;
        nvs.delete(&nvs_key(key)).await.map_err(|e| {
            warn!("could not delete {key:?}: {e:?}");
            StoreError
        })
    }
}

impl Clock for Esp {
    fn now_ms(&self) -> u64 {
        Instant::now().as_millis()
    }

    async fn sleep_ms(&self, ms: u64) {
        Timer::after_millis(ms).await;
    }
}

impl Random for Esp {
    fn random16(&self) -> [u8; 16] {
        let rng = esp_hal::rng::Rng::new();
        let mut bytes = [0u8; 16];
        for chunk in bytes.chunks_mut(4) {
            chunk.copy_from_slice(&rng.random().to_le_bytes());
        }
        bytes
    }
}

impl Crypto for Esp {
    /// On the SHA accelerator (about 4 times faster than software).
    async fn pbkdf2(&self, password: &[u8], salt: &[u8], iterations: u32) -> Option<[u8; 32]> {
        crate::hwsha::pbkdf2(password, salt, iterations).await
    }
}

impl Button for Esp {
    fn has_button(&self) -> bool {
        crate::leds::has_button()
    }

    fn confirm_waiting_ms(&self) -> Option<u64> {
        crate::leds::confirm_waiting_ms()
    }
}
