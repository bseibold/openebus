//! The `defs` partition (downloaded device definitions), mapped into the data
//! address space, so the library can borrow strings and tables from flash
//! (`Str::from_static`) instead of copying them to the heap.
//!
//! The flash cache maps 64 KB pages through the MMU. The bootloader maps the
//! app (code and read-only data) into the lowest entries; this maps the pages
//! that hold `defs` into the highest free entries of the data bus window
//! (0x3C000000..0x3C800000 on the ESP32-C3, 0x42000000..0x43000000 on the
//! ESP32-C6). The very top entry can be taken (seen on the ESP32-C6: entry
//! 255 maps the app's first page), so the highest free run is used. The
//! mapping stays for the whole run.
//!
//! After writing to `defs` (through [`crate::flash`]) call [`invalidate`]:
//! the cache may still hold the old bytes.

use core::sync::atomic::{AtomicU32, Ordering};

use embedded_storage::ReadStorage;
use log::{error, info, warn};
use openebus_device::image::{PARTITION_TABLE, partition_by_name};

/// Name of the partition in `partitions.csv`.
pub const PARTITION: &str = "defs";

#[cfg(any(feature = "esp32c3", feature = "esp32c6"))]
const PAGE: u32 = 0x10000;

static ADDR: AtomicU32 = AtomicU32::new(0);
static LEN: AtomicU32 = AtomicU32::new(0);
static OFFSET: AtomicU32 = AtomicU32::new(0);

/// Flash offset and size of the mapped `defs` partition.
pub fn partition() -> Option<(u32, u32)> {
    defs().map(|d| (OFFSET.load(Ordering::Relaxed), d.len() as u32))
}

/// The mapped `defs` partition; `None` without it (an adapter still on the
/// old partition table, or a chip without support here).
pub fn defs() -> Option<&'static [u8]> {
    let addr = ADDR.load(Ordering::Acquire);
    if addr == 0 {
        return None;
    }
    // SAFETY: mapped by `init` for the rest of the run, read-only.
    Some(unsafe {
        core::slice::from_raw_parts(addr as *const u8, LEN.load(Ordering::Relaxed) as usize)
    })
}

/// Finds and maps `defs`; call once at boot, after [`crate::init_flash`].
/// Logs whether the mapped bytes equal a plain flash read.
pub fn init() {
    let mut flash = crate::flash();
    let mut table = [0u8; 32 * 16];
    if ReadStorage::read(&mut flash, PARTITION_TABLE, &mut table).is_err() {
        error!("defs: cannot read the partition table");
        return;
    }
    let Some((offset, size)) = partition_by_name(&table, PARTITION) else {
        warn!("defs: no `{PARTITION}` partition (old partition table: needs one USB flash)");
        return;
    };
    let Some(addr) = chip::map(offset, size) else {
        return;
    };
    OFFSET.store(offset, Ordering::Relaxed);
    LEN.store(size, Ordering::Relaxed);
    ADDR.store(addr, Ordering::Release);

    // self-check: start and end of the partition, mapped against read
    let mapped = defs().unwrap();
    let mut buf = [0u8; 256];
    let mut ok = true;
    for at in [0, size - buf.len() as u32] {
        ok &= ReadStorage::read(&mut flash, offset + at, &mut buf).is_ok()
            && mapped[at as usize..at as usize + buf.len()] == buf;
    }
    if ok {
        info!(
            "defs: {} KB at flash {offset:#x} mapped to {addr:#x}",
            size / 1024
        );
    } else {
        error!("defs: mapped bytes differ from the flash, not used");
        ADDR.store(0, Ordering::Release);
    }
}

/// Drops cached bytes of `defs` after a write to it.
pub fn invalidate() {
    if let Some(defs) = defs() {
        chip::invalidate(defs.as_ptr() as u32, defs.len() as u32);
    }
}

/// The highest run of `pages` free MMU entries below `entries`: the first
/// entry of it.
#[cfg(any(feature = "esp32c3", feature = "esp32c6"))]
fn free_run(entries: u32, pages: u32, free: impl Fn(u32) -> bool) -> Option<u32> {
    let mut run = 0;
    for i in (0..entries).rev() {
        run = if free(i) { run + 1 } else { 0 };
        if run == pages {
            return Some(i);
        }
    }
    None
}

#[cfg(feature = "esp32c3")]
mod chip {
    use super::PAGE;
    use log::error;

    /// MMU table: 128 entries of 64 KB, shared by the instruction and the
    /// data bus (entry `i` maps 0x42000000 + i * 64 KB and 0x3C000000 + i *
    /// 64 KB).
    const MMU_TABLE: u32 = 0x600c_5000;
    const ENTRIES: u32 = 128;
    const INVALID: u32 = 1 << 8;
    const DBUS: u32 = 0x3c00_0000;
    /// `ext_ram` argument of `Cache_Dbus_MMU_Set`: map flash.
    const ACCESS_FLASH: u32 = 0;

    unsafe extern "C" {
        fn Cache_Suspend_ICache() -> u32;
        fn Cache_Resume_ICache(autoload: u32);
        fn Cache_Invalidate_ICache_All();
        fn Cache_Invalidate_Addr(addr: u32, size: u32);
        fn Cache_Dbus_MMU_Set(
            ext_ram: u32,
            vaddr: u32,
            paddr: u32,
            psize_kb: u32,
            num: u32,
            fixed: u32,
        ) -> i32;
    }

    fn entry(i: u32) -> u32 {
        // SAFETY: inside the MMU table
        unsafe { core::ptr::read_volatile((MMU_TABLE + i * 4) as *const u32) }
    }

    /// Maps flash `offset..offset + size` to the highest free entries;
    /// returns the address of `offset`.
    pub fn map(offset: u32, size: u32) -> Option<u32> {
        let first_page = offset / PAGE;
        let pages = (offset + size).div_ceil(PAGE) - first_page;
        let Some(first) = super::free_run(ENTRIES, pages, |i| entry(i) & INVALID != 0) else {
            error!("defs: no {pages} free MMU entries, not mapped");
            return None;
        };
        let vaddr = DBUS + first * PAGE;
        let r = critical_section::with(|_| set(vaddr, first_page * PAGE, pages));
        if r != 0 {
            error!("defs: mapping failed ({r})");
            return None;
        }
        Some(vaddr + offset % PAGE)
    }

    /// Runs from RAM: the cache (and so code in flash) is off meanwhile.
    #[esp_hal::ram]
    fn set(vaddr: u32, paddr: u32, pages: u32) -> i32 {
        // SAFETY: ROM functions; the entries are free (checked by `map`)
        unsafe {
            let autoload = Cache_Suspend_ICache();
            Cache_Invalidate_ICache_All();
            let r = Cache_Dbus_MMU_Set(ACCESS_FLASH, vaddr, paddr, 64, pages, 0);
            Cache_Resume_ICache(autoload);
            r
        }
    }

    pub fn invalidate(addr: u32, size: u32) {
        // SAFETY: ROM function, a mapped range
        unsafe { Cache_Invalidate_Addr(addr, size) }
    }
}

#[cfg(feature = "esp32c6")]
mod chip {
    use super::PAGE;
    use log::error;

    /// MMU table: 256 entries, one address space for code and data
    /// (0x42000000..0x43000000 with 64 KB pages), read and written through
    /// the index and content registers of SPI0 (ESP-IDF `mmu_ll.h`).
    const SPI0: u32 = 0x6000_2000;
    const ITEM_CONTENT: u32 = SPI0 + 0x37c;
    const ITEM_INDEX: u32 = SPI0 + 0x380;
    const POWER_CTRL: u32 = SPI0 + 0x384;
    const ENTRIES: u32 = 256;
    /// Entry bits: page number of the flash (bits 0..8), valid (bit 9);
    /// flash access is 0.
    const VALID: u32 = 1 << 9;
    const BASE: u32 = 0x4200_0000;

    unsafe extern "C" {
        fn Cache_Suspend_ICache() -> u32;
        fn Cache_Resume_ICache(autoload: u32);
        fn Cache_Invalidate_Addr(addr: u32, size: u32);
    }

    fn read(reg: u32) -> u32 {
        // SAFETY: an SPI0 register
        unsafe { core::ptr::read_volatile(reg as *const u32) }
    }

    fn entry(i: u32) -> u32 {
        // SAFETY: SPI0 registers; the index accepts any value
        unsafe { core::ptr::write_volatile(ITEM_INDEX as *mut u32, i) };
        read(ITEM_CONTENT)
    }

    /// Maps flash `offset..offset + size` to the highest free entries;
    /// returns the address of `offset`.
    pub fn map(offset: u32, size: u32) -> Option<u32> {
        // page size 0: 64 KB (what the bootloader sets)
        if (read(POWER_CTRL) >> 3) & 3 != 0 {
            error!("defs: MMU page size is not 64 KB, not mapped");
            return None;
        }
        let first_page = offset / PAGE;
        let pages = (offset + size).div_ceil(PAGE) - first_page;
        let Some(first) = super::free_run(ENTRIES, pages, |i| entry(i) & VALID == 0) else {
            error!("defs: no {pages} free MMU entries, not mapped");
            return None;
        };
        critical_section::with(|_| set(first, first_page, pages));
        if (first..first + pages).any(|i| entry(i) != (first_page + i - first) | VALID) {
            error!("defs: mapping failed");
            return None;
        }
        let vaddr = BASE + first * PAGE;
        invalidate(vaddr, pages * PAGE);
        Some(vaddr + offset % PAGE)
    }

    /// Runs from RAM: the cache (and so code in flash) is off meanwhile.
    #[esp_hal::ram]
    fn set(first: u32, first_page: u32, pages: u32) {
        // SAFETY: ROM functions and SPI0 registers; the entries are free
        // (checked by `map`)
        unsafe {
            let autoload = Cache_Suspend_ICache();
            for i in 0..pages {
                core::ptr::write_volatile(ITEM_INDEX as *mut u32, first + i);
                core::ptr::write_volatile(ITEM_CONTENT as *mut u32, (first_page + i) | VALID);
            }
            Cache_Resume_ICache(autoload);
        }
    }

    pub fn invalidate(addr: u32, size: u32) {
        // SAFETY: ROM function, a mapped range
        unsafe { Cache_Invalidate_Addr(addr, size) }
    }
}

#[cfg(not(any(feature = "esp32c3", feature = "esp32c6")))]
mod chip {
    use log::warn;

    pub fn map(_offset: u32, _size: u32) -> Option<u32> {
        warn!("defs: mapping not implemented for this chip");
        None
    }

    pub fn invalidate(_addr: u32, _size: u32) {}
}
