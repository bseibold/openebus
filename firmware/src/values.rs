//! Decoded values (standalone adapter): decodes every telegram with the
//! library (`crate::defs::library`: the built-in general definitions and the
//! installed device definitions) for the devices the user bound to
//! addresses, and keeps the latest value of each field. Logic:
//! `openebus_device::values`.
//!
//! The bindings are saved in NVS as JSON (`oe_devices`). Without bindings
//! only the general definitions apply (standard eBUS messages). A binding may
//! name a type of the catalog that is not installed yet: the device decodes
//! without a type until its definition is installed ([`library_changed`]).

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use embassy_sync::pubsub::WaitResult;
use embassy_time::Instant;
use esp_hal_wifimanager::Key;
use log::{info, warn};
use openebus_api::FromDevice;
use openebus_device::values::{self, DeviceSetting, Values};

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

/// The bindings as the user set them (with types not installed yet).
static SETTINGS: TaskCell<Vec<DeviceSetting>> = TaskCell(RefCell::new(Vec::new()));

/// Runs `f` with the store (created empty if not loaded).
pub fn with<R>(f: impl FnOnce(&mut Values<'static>) -> R) -> R {
    let mut store = STORE.0.borrow_mut();
    f(store.get_or_insert_with(|| Values::new(crate::defs::library(), Vec::new())))
}

/// A type a device may be bound to: installed, or a valid type name (it is
/// downloaded from the update server; a type the server does not have
/// shows as a problem in `GET /api/definitions`).
fn known(name: &str) -> bool {
    crate::defs::is_installed(name) || openebus_device::defs::valid_type_name(name)
}

fn bind(
    settings: &[DeviceSetting],
) -> Result<Vec<ebus_decode::table::Device>, values::DevicesError> {
    values::bind_known(crate::defs::library(), settings, known)
}

/// The library changed (definition installed or removed): the devices are
/// bound again and the store starts empty (its values point into the old
/// library).
pub fn library_changed() {
    let settings = SETTINGS.0.borrow().clone();
    let devices = bind(&settings).unwrap_or_else(|e| {
        warn!("values: devices refused by the new library ({e})");
        Vec::new()
    });
    *STORE.0.borrow_mut() = Some(Values::new(crate::defs::library(), devices));
}

/// Types bound to devices but not installed.
pub fn missing_types() -> Vec<String> {
    let mut out: Vec<String> = SETTINGS
        .0
        .borrow()
        .iter()
        .filter_map(|s| s.device_type.clone())
        .filter(|t| !crate::defs::is_installed(t))
        .collect();
    ebus_decode::sort::sort(&mut out);
    out.dedup();
    out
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
    match bind(&settings) {
        Ok(devices) => {
            info!("values: {} devices bound", devices.len());
            *SETTINGS.0.borrow_mut() = settings;
            with(|v| v.set_devices(devices));
        }
        Err(e) => warn!("values: saved devices refused ({e}), ignored"),
    }
}

/// The current bindings.
pub fn settings() -> Vec<DeviceSetting> {
    SETTINGS.0.borrow().clone()
}

/// Why new bindings were not taken.
pub enum SetError {
    Invalid(values::DevicesError),
    Storage,
}

/// Binds devices to addresses, saves them, and empties the store.
pub async fn set(settings: &[DeviceSetting]) -> Result<(), SetError> {
    let devices = bind(settings).map_err(SetError::Invalid)?;
    let json = serde_json::to_string(settings).map_err(|_| SetError::Storage)?;
    if let Some(nvs) = crate::config::nvs() {
        nvs.set(&KEY_DEVICES, json.as_str())
            .await
            .map_err(|_| SetError::Storage)?;
    }
    info!("values: {} devices bound", devices.len());
    *SETTINGS.0.borrow_mut() = settings.to_vec();
    with(|v| v.set_devices(devices));
    crate::defs::request_missing();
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
                crate::bus::count_loss(|l| {
                    l.decoder_missed = l.decoder_missed.wrapping_add(n as u32);
                });
                if lagged == n || lagged.is_multiple_of(100) {
                    warn!("values: {lagged} telegrams missed (decoding too slow)");
                }
            }
            WaitResult::Message(msg) => {
                if let FromDevice::Telegram(t) = &msg {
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
