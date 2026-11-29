//! Rollback of a firmware update that does not work (decisions:
//! `openebus_device::rollback`, read its documentation first).
//!
//! The bootloader does not roll back, so this firmware does it itself:
//!
//! - [`boot`] runs very early in `main` (after the watchdog is armed and the
//!   flash is initialised, before WiFi and anything else that can hang). It
//!   reads the `ota_state` of the booted slot in `otadata`: `New` starts a
//!   trial (written back as `PendingVerify`), `PendingVerify` means this
//!   firmware started before and never confirmed itself (watchdog reset,
//!   panic, power loss, restart): the other slot becomes the boot partition
//!   again and the chip restarts.
//! - [`trial`] is a task of its own, spawned right after, that watches WiFi
//!   and the eBUS signal against the state before the update ([`Record`], in
//!   RTC RAM, written by [`record_update`] when the update is activated) and
//!   either confirms the firmware (`Valid`) or rolls back at the deadline.
//! - The rolled-back build is remembered in NVS so that automatic updates do
//!   not install it again ([`rolled_back_build`]).
//!
//! If the other slot holds no usable image, nothing is rolled back: the
//! firmware stays, is confirmed, and the log says so (never brick).

use core::cell::{Cell, RefCell};

use alloc::string::String;
use critical_section::Mutex;
use embassy_time::{Instant, Timer};
use embedded_storage::{ReadStorage, Storage};
use esp_hal_ota::{Ota, OtaImgState};
use esp_hal_wifimanager::{Key, Nvs};
use log::{error, info, warn};
use openebus_device::image::{PARTITION_TABLE, app_slots, otadata_offset};
use openebus_device::rollback::{
    BootAction, DEADLINE_SECS, Entry, Health, ImageState, LastRollback, Observed, Policy, Reason,
    Record, RollbackStatus, TrialStatus, Verdict, Waiting, boot_action, current_entry, evaluate,
    fallback_ok,
};

/// Seconds until an unhealthy new firmware is rolled back. Build with
/// `OPENEBUS_TRIAL_DEADLINE_S=<seconds>` to test with a shorter time.
pub const DEADLINE: u64 = parse_secs(option_env!("OPENEBUS_TRIAL_DEADLINE_S"), DEADLINE_SECS);

const fn parse_secs(text: Option<&str>, default: u64) -> u64 {
    let Some(text) = text else { return default };
    let b = text.as_bytes();
    let mut v = 0u64;
    let mut i = 0;
    while i < b.len() {
        assert!(
            b[i].is_ascii_digit(),
            "OPENEBUS_TRIAL_DEADLINE_S: digits only"
        );
        v = v * 10 + (b[i] - b'0') as u64;
        i += 1;
    }
    assert!(v > 0, "OPENEBUS_TRIAL_DEADLINE_S must be > 0");
    v
}

/// Size of one `otadata` entry sector, and the offset of `ota_state` in an entry.
const OTADATA_SECTOR: u32 = 0x1000;
const STATE_OFFSET: u32 = 24;

const KEY_TIME: Key = Key::from_str("oe_rb_time");
const KEY_BUILD: Key = Key::from_str("oe_rb_build");
const KEY_REASON: Key = Key::from_str("oe_rb_reason");

static NVS: Mutex<Cell<Option<&'static Nvs>>> = Mutex::new(Cell::new(None));
static LAST: Mutex<RefCell<Option<LastRollback>>> = Mutex::new(RefCell::new(None));
static ROLLED_BACK_TIME: Mutex<Cell<Option<u64>>> = Mutex::new(Cell::new(None));
/// The trial in progress: what it still waits for.
static TRIAL: Mutex<Cell<Option<Waiting>>> = Mutex::new(Cell::new(None));

fn read_record() -> Option<Record> {
    // SAFETY: only these functions touch the area; reads and writes happen
    // in the early boot, the trial task and the update, never concurrently
    // in a way that matters (the CRC rejects a torn record).
    let bytes = unsafe { core::ptr::read_volatile(crate::rtcmem::rollback_record()) };
    Record::decode(&bytes)
}

fn write_record(bytes: [u8; Record::SIZE]) {
    // SAFETY: see `read_record`.
    unsafe { core::ptr::write_volatile(crate::rtcmem::rollback_record(), bytes) }
}

fn clear_record() {
    write_record([0; Record::SIZE]);
}

/// Health now: WiFi connected, eBUS signal present.
fn health_now() -> Health {
    Health {
        wifi: crate::leds::WIFI_CONNECTED.load(core::sync::atomic::Ordering::Relaxed),
        ebus: crate::bus::stats().0.signal,
    }
}

/// Saves what the adapter looks like now, because an update is about to be
/// activated: `previous` is the running slot (the one to roll back to),
/// `target` the slot with the new image (its build time identifies the
/// trial). Call before `Ota::finish`; a failure only means no record (the
/// new firmware then needs only the time to be confirmed).
pub fn record_update(previous: Option<usize>, target: Option<(u32, u32)>) {
    let build_time = target.and_then(|(offset, _)| {
        let mut block = [0u8; openebus_image::BLOCK_SIZE];
        let at = offset + openebus_image::BLOCK_OFFSET as u32;
        ReadStorage::read(&mut crate::flash(), at, &mut block).ok()?;
        openebus_image::Metadata::from_block_bytes(&block)
            .ok()
            .map(|m| m.build_time)
    });
    let Some(new_build_time) = build_time else {
        warn!("rollback: no build time in the new image, no health record");
        clear_record();
        return;
    };
    let record = Record {
        previous_slot: previous.map_or(u8::MAX, |s| s as u8),
        new_build_time,
        health: health_now(),
    };
    info!(
        "rollback: before the update: WiFi {}, eBUS signal {}",
        if record.health.wifi { "yes" } else { "no" },
        if record.health.ebus { "yes" } else { "no" },
    );
    write_record(record.encode());
}

fn state_of(state: OtaImgState) -> ImageState {
    match state {
        OtaImgState::New => ImageState::New,
        OtaImgState::PendingVerify => ImageState::PendingVerify,
        OtaImgState::Valid => ImageState::Valid,
        OtaImgState::Invalid => ImageState::Invalid,
        OtaImgState::Aborted => ImageState::Aborted,
        OtaImgState::Undefined => ImageState::Undefined,
    }
}

/// The flash layout needed here.
struct Layout {
    ota: Ota<crate::Flash>,
    /// Running OTA slot, number of OTA slots.
    booted: usize,
    count: usize,
    slots: alloc::vec::Vec<(u32, u32)>,
    otadata: u32,
}

impl Layout {
    fn read() -> Option<Self> {
        let ota = Ota::new(crate::flash())
            .map_err(|e| warn!("rollback: no OTA data: {e:?}"))
            .ok()?;
        let mut table = [0u8; 32 * 16];
        ReadStorage::read(&mut crate::flash(), PARTITION_TABLE, &mut table).ok()?;
        let slots = app_slots(&table);
        let otadata = otadata_offset(&table)?;
        let Some(booted) = ota.booted_partition() else {
            warn!("rollback: not running from an OTA slot, no rollback");
            return None;
        };
        Some(Self {
            ota,
            booted,
            count: slots.len(),
            slots,
            otadata,
        })
    }

    /// `(entry index, state)` of the booted slot in `otadata`.
    fn state(&mut self) -> Option<(usize, ImageState)> {
        let (a, b) = self.ota.boot_entries().ok()?;
        let entry = |e: &esp_hal_ota::EspOtaSelectEntry| Entry {
            seq: e.seq,
            state: state_of(e.ota_state),
        };
        current_entry([entry(&a), entry(&b)], self.booted, self.count)
    }

    fn other(&self) -> usize {
        (self.booted + 1) % self.count
    }

    fn fallback_ok(&self) -> bool {
        let Some(&slot) = self.slots.get(self.other()) else {
            return false;
        };
        let mut flash = crate::flash();
        fallback_ok(slot, crate::board::ID, |offset, buf| {
            ReadStorage::read(&mut flash, offset, buf)
        })
    }

    /// Writes `PendingVerify` into entry `index` (0 or 1) of `otadata`.
    fn set_pending(&mut self, index: usize) -> bool {
        let at = self.otadata + index as u32 * OTADATA_SECTOR + STATE_OFFSET;
        let bytes = (OtaImgState::PendingVerify as u32).to_le_bytes();
        Storage::write(&mut crate::flash(), at, &bytes).is_ok()
    }
}

/// The early boot check, see the module documentation. Returns what the
/// new firmware has to show to be confirmed if it is on trial (spawn
/// [`trial`] with it), `None` otherwise. Does not return after a rollback.
pub async fn boot(nvs: Option<&'static Nvs>) -> Option<Health> {
    critical_section::with(|cs| NVS.borrow(cs).set(nvs));
    load().await;
    let own_time = own_build_time();
    let Some(mut layout) = Layout::read() else {
        clear_record();
        return None;
    };
    let state = layout.state();
    let fallback = !matches!(
        state,
        Some((
            _,
            ImageState::New | ImageState::Valid | ImageState::Undefined
        )) | None
    ) && layout.fallback_ok();
    let action = boot_action(state.map(|(_, s)| s), fallback);
    info!(
        "rollback: boot slot {} state {:?}: {action:?}",
        layout.booted,
        state.map(|s| s.1)
    );
    match action {
        BootAction::Normal => {
            forget_rolled_back_if_running(own_time).await;
            forget_rolled_back_if_superseded(own_time).await;
            clear_record();
            None
        }
        BootAction::StartTrial => {
            forget_rolled_back_if_running(own_time).await;
            let required = Record::required(read_record(), own_time);
            if let Some((index, _)) = state
                && !layout.set_pending(index)
            {
                warn!("rollback: could not mark the trial in otadata");
            }
            info!(
                "rollback: new firmware on trial: must show WiFi {}, eBUS signal {} within {DEADLINE} s",
                if required.wifi { "yes" } else { "n/a" },
                if required.ebus { "yes" } else { "n/a" },
            );
            Some(required)
        }
        BootAction::RollBack(reason) => {
            roll_back(&mut layout, reason).await;
            // the other slot could not be activated: stay
            None
        }
        BootAction::NoFallback(reason) => {
            error!(
                "rollback: this firmware should be rolled back ({}), but the other slot holds no usable image: staying and confirming it",
                reason.text()
            );
            confirm(&mut layout.ota);
            clear_record();
            None
        }
    }
}

fn own_build_time() -> u64 {
    crate::image::block().metadata().map_or(0, |m| m.build_time)
}

/// Makes the other slot the boot partition and restarts. Returns only if
/// that failed.
async fn roll_back(layout: &mut Layout, reason: Reason) {
    error!(
        "rollback: rolling back build {} to slot {}: {}",
        crate::BUILD,
        layout.other(),
        reason.text()
    );
    save_rolled_back(reason).await;
    if let Err(e) = layout
        .ota
        .set_boot_partition(layout.other(), OtaImgState::Valid)
    {
        error!("rollback: could not activate the other slot: {e:?}");
        return;
    }
    // best effort: the entry of this image says invalid (the bootloader
    // ignores it, but the next update overwrites the entry anyway)
    let _ = layout.ota.mark_app_invalid();
    clear_record();
    info!("rollback: restarting into the previous firmware");
    Timer::after_millis(300).await;
    esp_hal::system::software_reset()
}

/// Marks the running firmware as valid.
fn confirm(ota: &mut Ota<crate::Flash>) {
    match ota.mark_app_valid() {
        Ok(()) => info!("firmware confirmed as valid"),
        Err(e) => warn!("could not confirm firmware: {e:?}"),
    }
}

// ---------------------------------------------------------------------------
// The trial

/// Watches a new firmware on trial and confirms it or rolls it back, once a
/// second. With the feature `test-no-health` WiFi and eBUS count as never
/// seen (and as required), so the trial always ends in a rollback.
#[embassy_executor::task]
pub async fn trial(required: Health) {
    let policy = Policy {
        deadline_secs: DEADLINE,
        ..Policy::default()
    };
    let required = if cfg!(feature = "test-no-health") {
        warn!("test hook: WiFi and eBUS count as absent during the trial");
        Health {
            wifi: true,
            ebus: true,
        }
    } else {
        required
    };
    let mut seen = Observed::default();
    loop {
        seen.uptime_secs = Instant::now().as_secs();
        let now = health_now();
        if cfg!(not(feature = "test-no-health")) {
            seen.wifi_seen |= now.wifi;
            seen.ebus_seen |= now.ebus;
        }
        match evaluate(&policy, required, &seen) {
            Verdict::Wait(waiting) => {
                critical_section::with(|cs| TRIAL.borrow(cs).set(Some(waiting)))
            }
            Verdict::Confirm => {
                if let Some(mut layout) = Layout::read() {
                    confirm(&mut layout.ota);
                }
                clear_record();
                forget_rolled_back_if_superseded(own_build_time()).await;
                critical_section::with(|cs| TRIAL.borrow(cs).set(None));
                return;
            }
            Verdict::RollBack(reason) => {
                let Some(mut layout) = Layout::read() else {
                    return;
                };
                if layout.fallback_ok() {
                    roll_back(&mut layout, reason).await;
                } else {
                    error!(
                        "rollback: {} within {DEADLINE} s, but the other slot holds no usable image: staying and confirming this firmware",
                        reason.text()
                    );
                    confirm(&mut layout.ota);
                }
                clear_record();
                critical_section::with(|cs| TRIAL.borrow(cs).set(None));
                return;
            }
        }
        Timer::after_secs(1).await;
    }
}

// ---------------------------------------------------------------------------
// The rolled-back build (NVS)

/// Remembers that this build was rolled back, for the next firmware.
async fn save_rolled_back(reason: Reason) {
    let Some(nvs) = critical_section::with(|cs| NVS.borrow(cs).get()) else {
        warn!("rollback: no settings storage, the rolled-back build is not remembered");
        return;
    };
    let time = own_build_time();
    let ok = nvs.set(&KEY_TIME, time).await.is_ok()
        && nvs.set(&KEY_BUILD, crate::BUILD).await.is_ok()
        && nvs.set(&KEY_REASON, reason.text()).await.is_ok();
    if !ok {
        warn!("rollback: could not save the rolled-back build");
    }
}

/// Loads the rolled-back build from NVS.
pub async fn load() {
    let Some(nvs) = critical_section::with(|cs| NVS.borrow(cs).get()) else {
        return;
    };
    let Ok(time) = nvs.get::<u64>(&KEY_TIME).await else {
        return;
    };
    // without the build (dismissed): still skipped, not shown
    let last = match nvs.get::<String>(&KEY_BUILD).await {
        Ok(build) => {
            let reason = nvs.get::<String>(&KEY_REASON).await.unwrap_or_default();
            info!("rollback: build {build} was rolled back before: {reason}");
            Some(LastRollback { build, reason })
        }
        Err(_) => {
            info!("rollback: the build of time {time} was rolled back before (dismissed)");
            None
        }
    };
    critical_section::with(|cs| {
        ROLLED_BACK_TIME.borrow(cs).set(Some(time));
        *LAST.borrow_ref_mut(cs) = last;
    });
}

/// Hides the last rollback in the status (`POST /api/rollback/dismiss`);
/// automatic updates still skip that build.
pub async fn dismiss() {
    if let Some(nvs) = critical_section::with(|cs| NVS.borrow(cs).get()) {
        for key in [&KEY_BUILD, &KEY_REASON] {
            let _ = nvs.delete(key).await;
        }
    }
    critical_section::with(|cs| *LAST.borrow_ref_mut(cs) = None);
}

/// The mark goes when that very build runs again (installed by hand or over
/// USB): the user decided.
async fn forget_rolled_back_if_running(own_time: u64) {
    if rolled_back_build() != Some(own_time) {
        return;
    }
    info!("rollback: this build was rolled back before, installed again on purpose");
    forget_rolled_back().await;
}

/// The mark also goes once a later build than the rolled-back one is
/// confirmed: updates only go to later builds, so it no longer skips
/// anything, and the status would report an old rollback as the last
/// update.
async fn forget_rolled_back_if_superseded(own_time: u64) {
    if !rolled_back_build().is_some_and(|t| own_time > t) {
        return;
    }
    info!("rollback: a later build than the rolled-back one is confirmed, forgetting it");
    forget_rolled_back().await;
}

async fn forget_rolled_back() {
    if let Some(nvs) = critical_section::with(|cs| NVS.borrow(cs).get()) {
        for key in [&KEY_TIME, &KEY_BUILD, &KEY_REASON] {
            let _ = nvs.delete(key).await;
        }
    }
    critical_section::with(|cs| {
        ROLLED_BACK_TIME.borrow(cs).set(None);
        *LAST.borrow_ref_mut(cs) = None;
    });
}

/// Build time of the firmware that was rolled back last: automatic updates
/// skip it.
pub fn rolled_back_build() -> Option<u64> {
    critical_section::with(|cs| ROLLED_BACK_TIME.borrow(cs).get())
}

/// Seconds the trial of this firmware runs at most still; `None` when no
/// trial runs. While it runs, updates and restarts are refused: an update
/// would overwrite the previous firmware (the rollback target), a restart
/// would count as a failed boot.
pub fn trial_remaining() -> Option<u64> {
    critical_section::with(|cs| TRIAL.borrow(cs).get())
        .map(|_| DEADLINE.saturating_sub(Instant::now().as_secs()).max(1))
}

/// The answer text for a request refused because of the trial.
pub fn trial_refusal(secs: u64) -> String {
    alloc::format!(
        "the new firmware is still being checked (at most {secs} s more), try again afterwards"
    )
}

/// Trial and last rollback for the status.
pub fn status() -> RollbackStatus {
    let waiting = critical_section::with(|cs| TRIAL.borrow(cs).get());
    RollbackStatus {
        trial: waiting.map(|w| TrialStatus {
            deadline_s: DEADLINE.saturating_sub(Instant::now().as_secs()),
            waiting_for: w.names(),
        }),
        last_rollback: critical_section::with(|cs| LAST.borrow_ref(cs).clone()),
    }
}
