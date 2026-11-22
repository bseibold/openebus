#![no_std]

extern crate alloc;

use core::cell::RefCell;

use critical_section::Mutex;
use embedded_storage::{ReadStorage, Storage};
use esp_storage::{FlashStorage, FlashStorageError};

pub mod board;
pub mod bus;
pub mod config;
pub mod http;
pub mod netlog;
pub mod status_log;
pub mod ws;

/// Crate version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Git commit of the build, with `-dirty` for uncommitted changes.
pub const COMMIT: &str = env!("OPENEBUS_COMMIT");
/// Build ID: the build time, `YYYYMMDD-HHMMSS` UTC.
pub const BUILD: &str = env!("OPENEBUS_BUILD");
/// Version, commit and build ID in one string, e.g. `0.1.0 (63e1e97a, build 20261122-121530)`.
pub const FULL_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("OPENEBUS_COMMIT"),
    ", build ",
    env!("OPENEBUS_BUILD"),
    ")"
);

/// The flash, for OTA updates and boot confirmation.
///
/// esp-storage determines the flash size from the chip ID whenever a
/// `FlashStorage` is created; on some boards that ID read returns nonsense
/// once WiFi runs (size 0: every access fails). So one `FlashStorage` is
/// created at boot by [`init_flash`] and shared through this handle.
///
/// The `FLASH` peripheral itself is owned by esp-hal-wifimanager's NVS, which
/// only writes while provisioning (before the HTTP server and boot
/// confirmation run). Flash operations block the (single) core, so they
/// cannot interleave with each other.
pub struct Flash;

static FLASH: Mutex<RefCell<Option<FlashStorage<'static>>>> = Mutex::new(RefCell::new(None));

/// Creates the shared flash access; call once at boot, before WiFi starts.
/// Returns the detected flash size in bytes.
pub fn init_flash() -> usize {
    // SAFETY: see [`Flash`].
    let storage = FlashStorage::new(unsafe { esp_hal::peripherals::FLASH::steal() });
    let capacity = storage.capacity();
    critical_section::with(|cs| FLASH.borrow_ref_mut(cs).replace(storage));
    capacity
}

/// The shared flash (see [`Flash`]).
pub fn flash() -> Flash {
    Flash
}

impl Flash {
    fn with<R>(
        f: impl FnOnce(&mut FlashStorage<'static>) -> Result<R, FlashStorageError>,
    ) -> Result<R, FlashStorageError> {
        critical_section::with(|cs| match FLASH.borrow_ref_mut(cs).as_mut() {
            Some(storage) => f(storage),
            None => Err(FlashStorageError::NotSupported),
        })
    }
}

impl ReadStorage for Flash {
    type Error = FlashStorageError;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        Self::with(|s| s.read(offset, bytes))
    }

    fn capacity(&self) -> usize {
        Self::with(|s| Ok(s.capacity())).unwrap_or(0)
    }
}

impl Storage for Flash {
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        Self::with(|s| s.write(offset, bytes))
    }
}
