//! The RTC fast RAM that survives resets, laid out as tagged entries (see
//! `openebus_device::rtcmem`): each user finds its entry by tag, so a new
//! firmware keeps the log and the rollback record of the previous one even
//! when the entries changed or the linker placed things differently.
//!
//! The memory is neither cleared nor initialised by software, panic,
//! watchdog or deep-sleep resets (the `persistent` attribute zeroes it only
//! after a power-on reset).

use core::ops::Range;

use openebus_device::rtcmem::{self, Entry, Found, TAG_LOG, TAG_ROLLBACK};

/// Size of the log ring buffer (header included).
const LOG_SIZE: u16 = 6144;

/// The entries of this firmware, in this order.
const ENTRIES: [Entry; 2] = [
    Entry {
        tag: TAG_LOG,
        len: LOG_SIZE,
    },
    Entry {
        tag: TAG_ROLLBACK,
        len: openebus_device::rollback::Record::SIZE as u16,
    },
];
const LOG: Range<usize> = rtcmem::offset(&ENTRIES, 0);
const ROLLBACK: Range<usize> = rtcmem::offset(&ENTRIES, 1);

/// 8 KB of RTC fast RAM on the ESP32-C3; the end may be reserved by the
/// bootloader, so stay below. Leaves room for entries of later firmware.
const SIZE: usize = 7 * 1024;
const _: () = assert!(rtcmem::size(&ENTRIES) <= SIZE);

#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut MEMORY: [u8; SIZE] = [0; SIZE];

/// Lays out the entries, keeping what the previous firmware left; returns
/// whether the log entry was kept. Call once at boot, before [`log`] and
/// [`rollback_record`], with the heap ready.
pub fn init() -> Found {
    // SAFETY: called once at startup before any other access.
    let memory = unsafe { &mut *core::ptr::addr_of_mut!(MEMORY) };
    rtcmem::arrange(memory, &ENTRIES)[0]
}

/// The log ring buffer's memory.
///
/// # Safety
///
/// Call once (the slice is exclusive), after [`init`].
pub unsafe fn log() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(MEMORY).cast::<u8>().add(LOG.start),
            LOG.len(),
        )
    }
}

/// The rollback record's memory (accessed with volatile reads and writes).
pub fn rollback_record() -> *mut [u8; openebus_device::rollback::Record::SIZE] {
    // SAFETY: in bounds by construction; disjoint from the log.
    unsafe {
        core::ptr::addr_of_mut!(MEMORY)
            .cast::<u8>()
            .add(ROLLBACK.start)
            .cast()
    }
}
