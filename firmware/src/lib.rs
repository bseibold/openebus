#![no_std]

extern crate alloc;

pub mod board;
pub mod bus;
pub mod config;
pub mod http;
pub mod netlog;
pub mod status_log;
pub mod ws;

/// Flash access for OTA updates.
///
/// The `FLASH` peripheral itself is owned by esp-hal-wifimanager's NVS, which
/// only writes while provisioning (before the HTTP server and boot
/// confirmation run). esp-hal-wifimanager's own OTA page uses the same pattern.
pub fn flash() -> esp_storage::FlashStorage<'static> {
    // SAFETY: see above; flash operations block the (single) core, so they
    // cannot interleave with each other.
    esp_storage::FlashStorage::new(unsafe { esp_hal::peripherals::FLASH::steal() })
}
