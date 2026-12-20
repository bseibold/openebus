#![no_std]

extern crate alloc;

use core::cell::RefCell;

use critical_section::Mutex;
use embedded_storage::{ReadStorage, Storage};
use esp_storage::{FlashStorage, FlashStorageError};

pub mod auth;
pub mod board;
pub mod bus;
pub mod config;
pub mod console;
pub mod defs;
pub mod factory;
pub mod flashmap;
pub mod hal;
pub mod http;
pub mod hwsha;
pub mod image;
pub mod leds;
pub mod memstats;
pub mod migrate;
pub mod mqtt;
pub mod netlog;
#[cfg(feature = "test-replay")]
pub mod replay;
pub mod rollback;
pub mod rtcmem;
pub mod secure_boot;
pub mod status_log;
#[cfg(feature = "tls")]
pub mod tls;
pub mod trust;
pub mod ui;
pub mod updates;
pub mod values;
pub mod watchdog;
pub mod wifi;
pub mod ws;

/// Version as `git describe`: `0.2.0` (the tagged release), `0.2.0-5-g34cad8f3`
/// (five commits after it), `0.1.0-g34cad8f3` (before the first tag), with
/// `-dirty` for uncommitted changes (see `build.rs`).
pub const VERSION: &str = env!("OPENEBUS_VERSION");
/// Git commit of the build, with `-dirty` for uncommitted changes.
pub const COMMIT: &str = env!("OPENEBUS_COMMIT");
/// Build ID, `YYYYMMDD-HHMMSS` UTC: the commit time, or the build time for a
/// build with uncommitted changes ([`TIME_KIND`]).
pub const BUILD: &str = env!("OPENEBUS_BUILD");
/// What [`BUILD`] and the image's build time are: `commit` (the commit
/// time) or `build` (the time of the build, uncommitted changes).
pub const TIME_KIND: &str = env!("OPENEBUS_TIME_KIND");
/// Version, commit and time in one string, labelled with its kind:
/// `0.2.0 (63e1e97a, committed 20261122-121530)`,
/// `0.2.0-5-g63e1e97a-dirty (built 20261122-121530)` (the commit only once).
pub const FULL_VERSION: &str = env!("OPENEBUS_FULL_VERSION");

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

impl Flash {
    /// Writes `bytes` at `offset` without erasing (bits only go from 1 to 0);
    /// `offset` and the length are multiples of 4.
    pub fn write_nor(&mut self, offset: u32, bytes: &[u8]) -> Result<(), FlashStorageError> {
        Self::with(|s| s.write_nor(offset, bytes))
    }

    /// Erases `from..to` (both multiples of 4096).
    pub fn erase(&mut self, from: u32, to: u32) -> Result<(), FlashStorageError> {
        Self::with(|s| s.erase(from, to))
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

/// RAM of the chip (internal SRAM).
#[cfg(feature = "esp32c3")]
pub const RAM_TOTAL: usize = 400 * 1024;
#[cfg(feature = "esp32c6")]
pub const RAM_TOTAL: usize = 512 * 1024;
#[cfg(feature = "esp32c5")]
pub const RAM_TOTAL: usize = 384 * 1024;

static IMAGE_SIZE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static SLOT_SIZE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static SLOT_OFFSET: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Reads the size of the running firmware image and its app slot; call once
/// at boot, after [`init_flash`].
pub fn measure_image() {
    use core::sync::atomic::Ordering;
    use openebus_device::image::{PARTITION_TABLE, app_slots, image_size};

    let mut flash = flash();
    let mut table = [0u8; 32 * 16];
    if ReadStorage::read(&mut flash, PARTITION_TABLE, &mut table).is_err() {
        return;
    }
    let slots = app_slots(&table);
    // esp-hal-ota derives the running partition from the flash MMU mapping of
    // the code (`mmu_hal`): exact even if both slots hold the same build. Only
    // when that fails (factory/test app) look for the slot whose block
    // metadata equals the compiled one.
    let booted = esp_hal_ota::Ota::new(crate::flash())
        .ok()
        .and_then(|ota| ota.booted_partition())
        .or_else(|| {
            let compiled = image::FIRMWARE_BLOCK.as_bytes();
            slots.iter().position(|&(offset, _)| {
                let mut block = [0u8; openebus_image::BLOCK_SIZE];
                let at = offset + openebus_image::BLOCK_OFFSET as u32;
                ReadStorage::read(&mut flash, at, &mut block).is_ok() && block == *compiled
            })
        });
    let Some(&(offset, size)) = booted.and_then(|i| slots.get(i)) else {
        return;
    };
    SLOT_OFFSET.store(offset, Ordering::Relaxed);
    SLOT_SIZE.store(size, Ordering::Relaxed);
    if let Some(image) = image_size(offset, |o, buf| ReadStorage::read(&mut flash, o, buf)) {
        IMAGE_SIZE.store(image, Ordering::Relaxed);
    }
}

/// Flash offset and size of the app partition the firmware runs from, if known.
pub fn running_slot() -> Option<(u32, u32)> {
    use core::sync::atomic::Ordering;
    let size = SLOT_SIZE.load(Ordering::Relaxed);
    (size != 0).then(|| (SLOT_OFFSET.load(Ordering::Relaxed), size))
}

/// Size of the app slot an update goes into (the other OTA slot), from the
/// partition table.
pub fn inactive_slot_size() -> Option<u32> {
    inactive_slot().map(|(_, size)| size)
}

/// Offset and size of the app slot an update goes into (the other OTA slot),
/// from the partition table.
pub fn inactive_slot() -> Option<(u32, u32)> {
    use openebus_device::image::{PARTITION_TABLE, app_slots};
    let (running, size) = running_slot()?;
    let mut table = [0u8; 32 * 16];
    ReadStorage::read(&mut flash(), PARTITION_TABLE, &mut table).ok()?;
    let slots = app_slots(&table);
    slots
        .iter()
        .find(|&&(offset, _)| offset != running)
        .copied()
        .or(Some((running, size)))
}

/// Size of the running firmware image and of its app slot, if known.
pub fn image_and_slot_size() -> (Option<u32>, Option<u32>) {
    use core::sync::atomic::Ordering;
    let known = |v: u32| (v != 0).then_some(v);
    (
        known(IMAGE_SIZE.load(Ordering::Relaxed)),
        known(SLOT_SIZE.load(Ordering::Relaxed)),
    )
}
