//! Hardware watchdog: resets the whole chip if the executor stops running.
//!
//! The main system watchdog of timer group 0 (MWDT0) is armed right after
//! boot with [`TIMEOUT`] and fed every [`FEED_INTERVAL`] by the [`run`] task.
//! The task is an ordinary embassy task on the single executor, so any
//! executor stall starves it: a task that blocks or spins without `await`, a
//! deadlock in a critical section, or a panic (the panic handler spins with
//! interrupts off). The watchdog counts in hardware and resets the system
//! (`ResetSystem`, reported as `CoreMwdt0`) without any interrupt or software
//! help.
//!
//! Why MWDT0 and not the RTC watchdog (RWDT): MWDT0 is what esp-hal and the
//! ESP-IDF bootloader hand over disabled and it needs no `LPWR` peripheral
//! (shared with esp-hal-wifimanager / the reset-reason code); its reset is
//! reported distinctly (`CoreMwdt0`). The RWDT would also work and keeps
//! counting through light sleep, which this firmware never uses.
//!
//! The 30 s timeout is far above the longest legitimate time the executor is
//! blocked: a 4 KB sector erase plus write (flash writes erase per sector, so
//! an OTA write of one chunk takes tens to a few hundred milliseconds, never
//! the whole slot at once), the RSA signature check (~145 ms), a TLS handshake
//! (~150 ms) and hashing the image (done in chunks with `await`s in between).
//! Waiting (WiFi connect, provisioning AP, 600 s reset timeout, update
//! downloads) is `await`ing, which does not block the feed task.
//!
//! The feed is deliberately unconditional: tying it to the liveness of single
//! tasks (HTTP, eBUS) would reset the adapter for legitimate states (no WiFi,
//! provisioning, no bus traffic) and add failure modes; a task stuck in an
//! `await` is not an executor problem and does not need a reset.
//!
//! Before the first firmware confirmation (`confirm_boot` in `main.rs`) a
//! watchdog reset counts like any other reset: a rollback-capable bootloader
//! falls back to the previous image.

use embassy_time::{Duration, Timer};
use esp_hal::peripherals::TIMG0;
use esp_hal::timer::timg::{MwdtStage, Wdt};

/// Time without a feed after which the chip is reset.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// How often the watchdog is fed.
pub const FEED_INTERVAL: Duration = Duration::from_secs(5);

/// The watchdog of timer group 0.
pub type Watchdog = Wdt<TIMG0<'static>>;

/// Arms the watchdog (reset of the whole system after [`TIMEOUT`]).
///
/// esp-hal disables all watchdogs in `esp_hal::init`; call this right after
/// it and spawn [`run`] as soon as the executor runs.
pub fn start(mut wdt: Watchdog) -> Watchdog {
    wdt.set_timeout(
        MwdtStage::Stage0,
        esp_hal::time::Duration::from_micros(TIMEOUT.as_micros()),
    );
    wdt.enable(); // stage 0 action: reset the system
    wdt.feed();
    wdt
}

/// Feeds the watchdog for as long as the executor runs.
#[embassy_executor::task]
pub async fn run(mut wdt: Watchdog) {
    loop {
        wdt.feed();
        Timer::after(FEED_INTERVAL).await;
    }
}

/// Test hook (feature `test-hang`): blocks the executor for good so the
/// watchdog has to fire.
#[cfg(feature = "test-hang")]
pub fn hang() -> ! {
    critical_section::with(|_| {
        #[allow(clippy::empty_loop)]
        loop {}
    })
}
