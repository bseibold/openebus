//! A status line in the log every [`INTERVAL`], from boot on (also during WiFi
//! setup), so a serial or log connection shows the adapter's state at any time.

use embassy_time::{Duration, Instant, Timer};
use esp_hal_wifimanager::WifiManager;
use openebus_device::status::{StatusLine, status_line};

use crate::bus;

/// Time between two status lines.
pub const INTERVAL: Duration = Duration::from_secs(60);

/// Remembers the byte counter of the previous line, to tell whether the bus
/// has a signal.
#[derive(Default)]
pub struct StatusLog {
    last_bytes: u32,
}

impl StatusLog {
    /// Logs one status line; `wifi` is `None` while not connected.
    pub fn log(&mut self, wifi: Option<&WifiManager>) {
        let (stats, _) = bus::stats();
        let line = status_line(
            &StatusLine {
                uptime_secs: Instant::now().as_secs(),
                ip: wifi.map(|w| w.ip()),
                rssi: wifi.and_then(|w| w.rssi()),
                free_heap: esp_alloc::HEAP.free(),
                bus: stats,
                losses: bus::losses(),
                new_bytes: stats.bytes.wrapping_sub(self.last_bytes),
            },
            INTERVAL.as_secs(),
        );
        self.last_bytes = stats.bytes;
        log::info!("{line}");
    }

    /// Logs a line every [`INTERVAL`] without WiFi; runs until dropped.
    pub async fn without_wifi(&mut self) -> ! {
        loop {
            Timer::after(INTERVAL).await;
            self.log(None);
        }
    }
}
