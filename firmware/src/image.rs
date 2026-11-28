//! The signed-image block and the trusted keys, see `docs/firmware-signing.md`.

use openebus_image::{Block, FLAG_DIRTY};

include!(concat!(env!("OUT_DIR"), "/trusted_keys.rs"));

/// ESP chip id of the selected chip, as in the image header.
#[cfg(feature = "esp32c3")]
pub const CHIP_ID: u16 = 5;

/// The firmware block: build metadata, signed by `openebus image sign`.
///
/// The esp-hal linker script places `.flash.appdesc.*` right behind the ESP
/// app descriptor (image offset 0x120).
#[unsafe(link_section = ".flash.appdesc.oefw")]
#[used]
pub static FIRMWARE_BLOCK: Block = Block::new(
    crate::board::ID,
    env!("CARGO_PKG_VERSION"),
    env!("OPENEBUS_CHANNEL"),
    env!("OPENEBUS_COMMIT"),
    CHIP_ID,
    if is_dirty() { FLAG_DIRTY } else { 0 },
    parse_u64(env!("OPENEBUS_BUILD_TIME")),
);

const fn is_dirty() -> bool {
    matches!(env!("OPENEBUS_DIRTY").as_bytes(), b"1")
}

const fn parse_u64(s: &str) -> u64 {
    let b = s.as_bytes();
    let mut v = 0u64;
    let mut i = 0;
    while i < b.len() {
        assert!(b[i].is_ascii_digit());
        v = v * 10 + (b[i] - b'0') as u64;
        i += 1;
    }
    v
}

/// The firmware block as compiled (without signatures).
pub fn block() -> &'static Block {
    &FIRMWARE_BLOCK
}

// ---------------------------------------------------------------------------
// Boot self-check

use core::cell::Cell;

use critical_section::Mutex;
use embassy_time::Timer;
use embedded_storage::ReadStorage;
use log::{info, warn};
use openebus_device::selfcheck::{self, Begin, SignatureStatus};

static SIGNATURE: Mutex<Cell<SignatureStatus>> = Mutex::new(Cell::new(SignatureStatus::Pending));

/// Result of the boot self-check ([`SignatureStatus::Pending`] until done).
pub fn signature() -> SignatureStatus {
    critical_section::with(|cs| SIGNATURE.borrow(cs).get())
}

/// The self-check result for humans (console).
pub fn signature_text() -> alloc::string::String {
    signature().describe(TRUSTED_KEY_NAMES)
}

/// Bytes per flash read. Reads block the core (and mask interrupts), so they
/// are kept short; the task yields after each.
const CHUNK: usize = 2048;

/// Checks the firmware image in flash (the app partition the code runs from,
/// see [`crate::running_slot`]) and stores the result for [`signature`].
/// Hashing about 1 MB takes a few seconds; the task yields between chunks.
#[embassy_executor::task]
pub async fn self_check() {
    let status = run_check().await;
    critical_section::with(|cs| SIGNATURE.borrow(cs).set(status));
    match status {
        SignatureStatus::Signed(_) => {
            info!("firmware signature: {}", status.describe(TRUSTED_KEY_NAMES))
        }
        SignatureStatus::Unsigned => warn!("firmware signature: image is not signed"),
        SignatureStatus::Invalid => {
            warn!("firmware signature: INVALID, no valid signature by a trusted key")
        }
        SignatureStatus::Mismatch => {
            warn!("firmware signature: flash image differs from the running firmware")
        }
        SignatureStatus::Error => warn!("firmware signature: could not read the image"),
        SignatureStatus::Pending => {}
    }
}

async fn run_check() -> SignatureStatus {
    let Some((offset, size)) = crate::running_slot() else {
        warn!("firmware signature: running partition unknown");
        return SignatureStatus::Error;
    };
    let mut flash = crate::flash();
    let mut header = [0u8; openebus_image::HEADER_LEN];
    if flash.read(offset, &mut header).is_err() {
        return SignatureStatus::Error;
    }
    let mut check = match selfcheck::begin(&FIRMWARE_BLOCK, &header, size as usize) {
        Begin::Done(status) => return status,
        Begin::Hash(check) => check,
    };
    let mut buf = [0u8; CHUNK];
    while check.position() < check.signed_len() {
        let at = check.position();
        let n = (check.signed_len() - at).min(CHUNK);
        if flash.read(offset + at as u32, &mut buf[..n]).is_err() {
            return SignatureStatus::Error;
        }
        check.update(&buf[..n]);
        Timer::after_millis(1).await;
    }
    check.finish(TRUSTED_KEYS)
}
