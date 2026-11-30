//! Decoded values (standalone adapter): decodes every telegram with the
//! compiled-in definitions (`openebus_library::LIBRARY`) for the devices the
//! user bound to addresses, and keeps the latest value of each field. Logic:
//! `openebus_device::values`.
//!
//! The bindings are saved in NVS as JSON (`oe_devices`). Without bindings
//! only the general definitions apply (standard eBUS messages).

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use embassy_sync::pubsub::WaitResult;
use embassy_time::Instant;
use esp_hal_wifimanager::Key;
use log::{info, warn};
use openebus_api::FromDevice;
use openebus_device::values::{self, DeviceSetting, Values};
use openebus_library::LIBRARY;

use crate::bus;

const KEY_DEVICES: Key = Key::from_str("oe_devices");

/// The store. Used only by tasks of the main executor (decoder, HTTP, MQTT,
/// startup), never in an interrupt or by the bus executor, so it needs no
/// critical section: one would switch off every interrupt while a telegram
/// is decoded or a value turned into JSON, and hold off the bus interrupt
/// that sends the arbitration address (its timing allows about 130 µs).
static STORE: TaskCell<Option<Values<'static>>> = TaskCell(RefCell::new(None));

/// A `RefCell` shared by the tasks of the main executor.
struct TaskCell<T>(RefCell<T>);

// SAFETY: the chip has one core; the cell is used only from tasks of the
// main (thread-mode) executor, and `with` borrows it only for a synchronous
// closure, so no two borrows overlap (a task cannot be suspended inside it,
// and nothing else touches it).
unsafe impl<T> Sync for TaskCell<T> {}

fn now_s() -> u32 {
    Instant::now().as_secs() as u32
}

/// Runs `f` with the store (created empty if not loaded).
pub fn with<R>(f: impl FnOnce(&mut Values<'static>) -> R) -> R {
    let mut store = STORE.0.borrow_mut();
    f(store.get_or_insert_with(|| Values::new(&LIBRARY, Vec::new())))
}

/// Loads the device bindings from NVS.
pub async fn load() {
    let Some(nvs) = crate::config::nvs() else {
        return;
    };
    let Ok(json) = nvs.get::<String>(&KEY_DEVICES).await else {
        return;
    };
    let settings: Vec<DeviceSetting> = match serde_json::from_str(&json) {
        Ok(s) => s,
        Err(e) => {
            warn!("values: saved devices unreadable ({e}), ignored");
            return;
        }
    };
    match values::bind(&LIBRARY, &settings) {
        Ok(devices) => {
            info!("values: {} devices bound", devices.len());
            with(|v| v.set_devices(devices));
        }
        Err(e) => warn!("values: saved devices refused ({e}), ignored"),
    }
}

/// The current bindings.
pub fn settings() -> Vec<DeviceSetting> {
    with(|v| values::settings_of(&LIBRARY, v.devices()))
}

/// Why new bindings were not taken.
pub enum SetError {
    Invalid(values::DevicesError),
    Storage,
}

/// Binds devices to addresses, saves them, and empties the store.
pub async fn set(settings: &[DeviceSetting]) -> Result<(), SetError> {
    let devices = values::bind(&LIBRARY, settings).map_err(SetError::Invalid)?;
    let json = serde_json::to_string(settings).map_err(|_| SetError::Storage)?;
    if let Some(nvs) = crate::config::nvs() {
        nvs.set(&KEY_DEVICES, json.as_str())
            .await
            .map_err(|_| SetError::Storage)?;
    }
    info!("values: {} devices bound", devices.len());
    with(|v| v.set_devices(devices));
    Ok(())
}

/// JSON before the values (see `values::values_head_json`).
pub fn head_json(language: &str) -> String {
    with(|v| values::values_head_json(v, language))
}

/// JSON of value `index`, `None` past the end.
pub fn value_json(index: usize, language: &str) -> Option<String> {
    let now = now_s();
    with(|v| v.value_json(index, language, now))
}

/// Decodes the telegrams of the bus.
#[embassy_executor::task]
pub async fn run() {
    let Ok(mut events) = bus::EVENTS.subscriber() else {
        warn!("values: no event subscription left, not decoding");
        return;
    };
    let mut lagged: u64 = 0;
    loop {
        match events.next_message().await {
            WaitResult::Lagged(n) => {
                lagged += n;
                if lagged == n || lagged.is_multiple_of(100) {
                    warn!("values: {lagged} telegrams missed (decoding too slow)");
                }
            }
            WaitResult::Message(event) => {
                if event.to.is_some() {
                    continue;
                }
                if let FromDevice::Telegram(t) = &event.msg {
                    if t.unanswered || t.rejected {
                        continue;
                    }
                    let frame = ebus_decode::Frame {
                        src: t.src.0,
                        dst: t.dst.0,
                        pb: t.pb.0,
                        sb: t.sb.0,
                        data: &t.data.0,
                        response: t.response.as_ref().map(|r| r.0.as_slice()),
                    };
                    let now = now_s();
                    with(|v| {
                        v.on_frame(&frame, now);
                    });
                }
            }
        }
    }
}
