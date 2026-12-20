//! Test hook (feature `test-replay`), never in normal builds: publishes the
//! telegrams of `openebus_device::replay` as if they came from the bus, one
//! every 2 s, so decoding, values and their web page can be tested on a
//! board without eBUS. The outside temperature changes with every round.

use embassy_time::{Instant, Timer};
use log::warn;
use openebus_api::FromDevice;
use openebus_device::replay::{INTERVAL_MS, Replay, TELEGRAMS};

#[embassy_executor::task]
pub async fn run() {
    warn!(
        "test hook: replaying {} telegrams every {} s",
        TELEGRAMS.len(),
        INTERVAL_MS / 1000
    );
    let mut replay = Replay::new();
    loop {
        let t = replay.next_telegram(Instant::now().as_millis());
        crate::bus::publish(None, FromDevice::Telegram(t));
        Timer::after_millis(INTERVAL_MS).await;
    }
}
