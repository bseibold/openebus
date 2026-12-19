//! Moves an adapter with the first partition table to the current one, over
//! the air (decisions: `openebus_device::migrate`, read its documentation
//! first).
//!
//! [`run`] is a task: a minute after boot, once the firmware is confirmed, it
//! reads the table and does the step `migrate::plan` names, then restarts.
//! While it runs, [`busy`] is set: firmware uploads and automatic updates are
//! refused, they would write into the slots being moved.

use core::sync::atomic::{AtomicBool, Ordering};

use alloc::vec;
use embassy_time::Timer;
use embedded_storage::{ReadStorage, Storage};
use esp_hal_ota::{Ota, OtaImgState};
use log::{error, info, warn};
use openebus_device::image::app_slots;
use openebus_device::migrate::{self, Step, TABLE};

use crate::flash;

static BUSY: AtomicBool = AtomicBool::new(false);

/// A migration step is writing the flash.
pub fn busy() -> bool {
    BUSY.load(Ordering::Acquire)
}

/// Seconds after boot before the check (the trial of an update, if any, has
/// started by then and shows in `rollback::trial_remaining`).
const START_DELAY_S: u64 = 60;
const SECTOR: u32 = 4096;

#[embassy_executor::task]
pub async fn run() {
    Timer::after_secs(START_DELAY_S).await;
    loop {
        match check().await {
            Some(secs) => Timer::after_secs(secs).await,
            None => return,
        }
    }
}

/// One check: `Some(seconds)` to check again after them.
async fn check() -> Option<u64> {
    let mut table = vec![0u8; SECTOR as usize];
    ReadStorage::read(&mut flash(), TABLE, &mut table).ok()?;
    if migrate::layout(&table) != migrate::Layout::Old {
        return None;
    }
    let confirmed = crate::rollback::trial_remaining().is_none()
        && Ota::new(flash())
            .ok()
            .and_then(|mut ota| ota.image_state().ok())
            .is_none_or(|s| matches!(s, OtaImgState::Valid | OtaImgState::Undefined));
    let slots = app_slots(&table);
    let running = crate::running_slot();
    let booted = running.and_then(|(offset, _)| slots.iter().position(|s| s.0 == offset));
    let image_len = running.map_or(0, |(offset, _)| image_len(offset));
    let step = migrate::plan(&table, booted, image_len, confirmed);
    let what = match &step {
        Step::Nothing => "nothing",
        Step::Later(_) => "later",
        Step::Refuse(_) => "refused",
        Step::CopyToFirstSlot { .. } => "copy the firmware to ota_0",
        Step::SwitchTable { .. } => "write the new partition table",
    };
    info!("migrate: old partition table, slot {booted:?}, image {image_len} bytes: {what}");
    match step {
        Step::Nothing => None,
        Step::Later(why) => {
            info!("migrate: later ({why})");
            Some(30)
        }
        Step::Refuse(why) => {
            warn!("migrate: not possible over the air ({why}); flash over USB");
            None
        }
        Step::CopyToFirstSlot { from, to, len } => {
            if !begin() {
                return Some(30);
            }
            match copy(from, to, len).await {
                Ok(()) => {
                    let activated = Ota::new(flash())
                        .and_then(|mut ota| ota.set_boot_partition(0, OtaImgState::Valid));
                    match activated {
                        Ok(()) => restart("copied to ota_0, restarting from there").await,
                        Err(e) => error!("migrate: could not activate ota_0: {e:?}"),
                    }
                }
                Err(e) => error!("migrate: copy to ota_0 failed: {e}"),
            }
            BUSY.store(false, Ordering::Release);
            None
        }
        Step::SwitchTable {
            erase,
            otadata_at,
            otadata,
            table: new,
        } => {
            if !begin() {
                return Some(30);
            }
            match switch(erase, otadata_at, &otadata, &new).await {
                Ok(()) => restart("new partition table written, restarting").await,
                Err(e) => error!("migrate: {e}"),
            }
            BUSY.store(false, Ordering::Release);
            None
        }
    }
}

/// Takes the flash for the migration; `false` while an update runs.
fn begin() -> bool {
    if crate::updates::busy() || crate::http::ota_in_progress() || crate::defs::busy() {
        info!("migrate: an update is running, later");
        return false;
    }
    BUSY.store(true, Ordering::Release);
    true
}

/// Length of the image at `offset` including its signature sector.
fn image_len(offset: u32) -> u32 {
    let mut flash = flash();
    openebus_image::esp::walk(|at, buf| ReadStorage::read(&mut flash, offset + at as u32, buf))
        .map_or(0, |info| (info.sector_offset() as u32) + SECTOR)
}

/// Copies `len` bytes (rounded up to sectors) from `from` to `to` and reads
/// them back.
async fn copy(from: u32, to: u32, len: u32) -> Result<(), &'static str> {
    let len = len.next_multiple_of(SECTOR);
    let mut buf = vec![0u8; SECTOR as usize];
    let mut back = vec![0u8; SECTOR as usize];
    let mut at = 0;
    info!("migrate: copying {len} bytes from {from:#x} to {to:#x}");
    while at < len {
        ReadStorage::read(&mut flash(), from + at, &mut buf).map_err(|_| "read")?;
        Storage::write(&mut flash(), to + at, &buf).map_err(|_| "write")?;
        ReadStorage::read(&mut flash(), to + at, &mut back).map_err(|_| "read back")?;
        if buf != back {
            return Err("the copy differs");
        }
        at += SECTOR;
        // let the other tasks (and the watchdog feed) run
        Timer::after_millis(2).await;
    }
    Ok(())
}

/// Erases the new `otadata` and `defs`, writes the `otadata` entry, then the
/// new table (read back; written again up to three times).
async fn switch(
    erase: (u32, u32),
    otadata_at: u32,
    otadata: &[u8],
    table: &[u8],
) -> Result<(), &'static str> {
    info!("migrate: erasing {:#x}..{:#x}", erase.0, erase.1);
    let mut at = erase.0;
    while at < erase.1 {
        flash().erase(at, at + SECTOR).map_err(|_| "erase failed")?;
        at += SECTOR;
        Timer::after_millis(2).await;
    }
    Storage::write(&mut flash(), otadata_at, otadata).map_err(|_| "otadata write failed")?;
    let mut back = [0u8; 32];
    ReadStorage::read(&mut flash(), otadata_at, &mut back).map_err(|_| "otadata read failed")?;
    if back != otadata {
        return Err("otadata differs after writing");
    }
    crate::flashmap::invalidate();
    // the one risky moment: a power loss now leaves no partition table
    let mut sector = vec![0xffu8; SECTOR as usize];
    sector[..table.len()].copy_from_slice(table);
    let mut readback = vec![0u8; SECTOR as usize];
    for attempt in 1..=3 {
        info!("migrate: writing the partition table (attempt {attempt})");
        if Storage::write(&mut flash(), TABLE, &sector).is_ok()
            && ReadStorage::read(&mut flash(), TABLE, &mut readback).is_ok()
            && readback == sector
        {
            return Ok(());
        }
    }
    Err("the partition table could not be written: the adapter needs a USB flash")
}

async fn restart(why: &str) -> ! {
    info!("migrate: {why}");
    Timer::after_millis(500).await;
    esp_hal::system::software_reset()
}
