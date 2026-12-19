//! The signed-image block and the trusted keys, see `docs/firmware-signing.md`.

use openebus_image::{Block, FLAG_DIRTY};

include!(concat!(env!("OUT_DIR"), "/trusted_keys.rs"));
include!(concat!(env!("OUT_DIR"), "/definitions_keys.rs"));

/// ESP chip id of the selected chip, as in the image header.
#[cfg(feature = "esp32c3")]
pub const CHIP_ID: u16 = 5;
#[cfg(feature = "esp32c6")]
pub const CHIP_ID: u16 = 13;
#[cfg(feature = "esp32c5")]
pub const CHIP_ID: u16 = 23;

/// The firmware block: build metadata (128 bytes, format 1).
///
/// The esp-hal linker script places `.flash.appdesc.*` right behind the ESP
/// app descriptor (image offset 0x120).
#[unsafe(link_section = ".flash.appdesc.oefw")]
#[used]
pub static FIRMWARE_BLOCK: Block = Block::new(
    crate::board::ID,
    env!("OPENEBUS_VERSION"),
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
use embassy_time::{Instant, Timer};
use embedded_storage::ReadStorage;
use log::{info, warn};
use openebus_device::selfcheck::{self, Begin, SignatureStatus};

static SIGNATURE: Mutex<Cell<SignatureStatus>> = Mutex::new(Cell::new(SignatureStatus::Pending));
/// Secure Boot chip: the running image has a valid signature by one of the
/// chip's eFuse keys (`None` until the self-check is done).
static CHIP_SIGNED: Mutex<Cell<Option<bool>>> = Mutex::new(Cell::new(None));

/// Result of the boot self-check for the chip's own keys, see
/// [`openebus_device::selfcheck::ImageCheck::finish_with_chip`] (`None`
/// while pending; `Some(false)` without Secure Boot).
pub fn chip_signed() -> Option<bool> {
    critical_section::with(|cs| CHIP_SIGNED.borrow(cs).get())
}

/// Result of the boot self-check ([`SignatureStatus::Pending`] until done).
pub fn signature() -> SignatureStatus {
    critical_section::with(|cs| SIGNATURE.borrow(cs).get())
}

/// The self-check result for humans (console).
pub fn signature_text() -> alloc::string::String {
    crate::trust::with_keys(|_, names| signature().describe(names))
}

/// Bytes per flash read. Reads block the core (and mask interrupts), so they
/// are kept short; the task yields after each.
const CHUNK: usize = 2048;

/// Checks the firmware image in flash (the app partition the code runs from,
/// see [`crate::running_slot`]) and stores the result for [`signature`].
/// Hashing about 1 MB takes a few seconds; the task yields between chunks.
#[embassy_executor::task]
pub async fn self_check() {
    let started = Instant::now();
    let secure_boot = crate::secure_boot::enforced();
    let chip_keys = secure_boot
        .as_ref()
        .map(|sb| sb.active_digests())
        .unwrap_or_default();
    let (status, chip_signed) = run_check(&chip_keys).await;
    let ms = started.elapsed().as_millis();
    critical_section::with(|cs| {
        SIGNATURE.borrow(cs).set(status);
        CHIP_SIGNED.borrow(cs).set(Some(chip_signed));
    });
    if secure_boot.is_some() {
        if chip_signed {
            info!("Secure Boot: the running image is signed by a key of the chip");
        } else {
            warn!(
                "Secure Boot: the running image has no valid signature by a key of the chip (the bootloader would refuse it)"
            );
        }
    }
    match status {
        SignatureStatus::Signed(_) => info!(
            "firmware signature: {} (checked in {ms} ms)",
            crate::trust::with_keys(|_, names| status.describe(names))
        ),
        SignatureStatus::Unsigned => {
            warn!("firmware signature: image is not signed (checked in {ms} ms)")
        }
        SignatureStatus::Untrusted => {
            warn!("firmware signature: signed, but not by a trusted key (checked in {ms} ms)")
        }
        SignatureStatus::Invalid => warn!(
            "firmware signature: INVALID, a trusted signature does not verify or the image is damaged (checked in {ms} ms)"
        ),
        SignatureStatus::Mismatch => {
            warn!("firmware signature: flash image differs from the running firmware")
        }
        SignatureStatus::Error => warn!("firmware signature: could not read the image"),
        SignatureStatus::Pending => {}
    }
}

async fn run_check(chip_keys: &[[u8; 32]]) -> (SignatureStatus, bool) {
    let Some((offset, size)) = crate::running_slot() else {
        warn!("firmware signature: running partition unknown");
        return (SignatureStatus::Error, false);
    };
    let mut flash = crate::flash();
    let mut read = |at: usize, buf: &mut [u8]| flash.read(offset + at as u32, buf);
    let trusted = crate::trust::keys();
    let mut check = match selfcheck::begin(
        &FIRMWARE_BLOCK,
        &trusted,
        chip_keys,
        size as usize,
        &mut read,
    ) {
        Begin::Done(status) => return (status, false),
        Begin::Hash(check) => check,
    };
    let mut buf = [0u8; CHUNK];
    while check.position() < check.hash_len() {
        let at = check.position();
        let n = (check.hash_len() - at).min(CHUNK);
        if read(at, &mut buf[..n]).is_err() {
            return (SignatureStatus::Error, false);
        }
        check.update(&buf[..n]);
        Timer::after_millis(1).await;
    }
    check.finish_with_chip(&trusted, chip_keys)
}
