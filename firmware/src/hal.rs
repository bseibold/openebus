//! The ESP32 implementation of the device logic's hardware traits
//! (`openebus_device::hal`): NVS storage, the system timer, the hardware RNG
//! and SHA accelerator, the board's button, the `defs` partition.

use alloc::string::String;

use embassy_time::{Instant, Timer};
use esp_hal_wifimanager::Key as NvsKey;
use log::warn;
use openebus_device::hal::{
    Button, Clock, Crypto, DefsFlash, FlashError, Key, Random, Storage, StoreError,
};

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
        Key::Devices => NvsKey::from_str("oe_devices"),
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

/// The `defs` partition (`crate::flashmap`): reads go to where it is
/// mapped into memory, writes through [`crate::flash`]. The soundness rules
/// of [`DefsFlash`] apply to the mapped memory: the flash cache holds what
/// the CPU reads, a write goes through the SPI flash controller (not
/// through the pointers the library holds), and the callers write only
/// where nothing is borrowed. [`DefsFlash::defs_map`] hands out the mapping
/// itself, no copy.
impl DefsFlash for Esp {
    fn defs_size(&self) -> Option<u32> {
        crate::flashmap::partition().map(|(_, size)| size)
    }

    fn defs_sector_size(&self) -> u32 {
        4096
    }

    fn defs_erase(&self, offset: u32) -> Result<(), FlashError> {
        let (base, _) = crate::flashmap::partition().ok_or(FlashError)?;
        crate::flash()
            .erase(base + offset, base + offset + 4096)
            .map_err(|e| {
                warn!("defs: erase at {offset:#x} failed: {e:?}");
                FlashError
            })
    }

    fn defs_write(&self, offset: u32, bytes: &[u8]) -> Result<(), FlashError> {
        let (base, _) = crate::flashmap::partition().ok_or(FlashError)?;
        crate::flash().write_nor(base + offset, bytes).map_err(|e| {
            warn!("defs: write at {offset:#x} failed: {e:?}");
            FlashError
        })
    }

    fn defs_invalidate(&self) {
        crate::flashmap::invalidate();
    }

    fn defs_copy(&self, offset: u32, out: &mut [u8]) -> Result<(), FlashError> {
        let from = offset as usize;
        let bytes = crate::flashmap::defs()
            .and_then(|part| part.get(from..from.checked_add(out.len())?))
            .ok_or(FlashError)?;
        out.copy_from_slice(bytes);
        Ok(())
    }

    fn defs_map(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
        let from = offset as usize;
        crate::flashmap::defs()?.get(from..from.checked_add(len as usize)?)
    }
}
