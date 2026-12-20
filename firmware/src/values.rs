//! Decoded values (standalone adapter): decodes every telegram with the
//! library (`crate::defs::library`: the built-in general definitions and the
//! installed device definitions) for the devices the user bound to
//! addresses, and keeps the latest value of each field. State and logic:
//! `openebus_device::values` (`Store`); here the instance, the glue with the
//! definitions (`crate::defs`) and the subscription loop.
//!
//! The bindings are saved in NVS as JSON (`oe_devices`). Without bindings
//! only the general definitions apply (standard eBUS messages). A binding may
//! name a type of the catalog that is not installed yet: the device decodes
//! without a type until its definition is installed ([`library_changed`]).

use alloc::string::String;
use alloc::vec::Vec;

use embassy_sync::pubsub::WaitResult;
use embassy_time::Instant;
use log::warn;
use openebus_api::FromDevice;
use openebus_device::values::{DeviceSetting, Store, Values};

use crate::bus;
use crate::hal::Esp;

/// The store. Used only by tasks of the main executor (see
/// `openebus_device::values::Store`).
static STORE: Store = Store::new();

/// The store, for `crate::updates`.
pub fn store() -> &'static Store {
    &STORE
}

fn now_s() -> u32 {
    Instant::now().as_secs() as u32
}

/// Runs `f` with the store (created empty if not loaded).
pub fn with<R>(f: impl FnOnce(&mut Values<'static>) -> R) -> R {
    STORE.with(crate::defs::store(), f)
}

/// The library changed (definition installed or removed): the devices are
/// bound again and the store starts empty (its values point into the old
/// library).
pub fn library_changed() {
    STORE.library_changed(crate::defs::store());
}

/// Types bound to devices but not installed.
pub fn missing_types() -> Vec<String> {
    STORE.missing_types(crate::defs::store())
}

/// Loads the device bindings from NVS.
pub async fn load() {
    STORE.load(&Esp, crate::defs::store()).await;
}

/// The current bindings.
pub fn settings() -> Vec<DeviceSetting> {
    STORE.settings()
}

pub use openebus_device::values::SetError;

/// Binds devices to addresses, saves them, and empties the store.
pub async fn set(settings: &[DeviceSetting]) -> Result<(), SetError> {
    STORE.set(&Esp, crate::defs::store(), settings).await?;
    crate::defs::request_missing();
    Ok(())
}

/// JSON before the values (see `values::values_head_json`).
pub fn head_json(language: &str) -> String {
    STORE.head_json(crate::defs::store(), language)
}

/// JSON of value `index`, `None` past the end.
pub fn value_json(index: usize, language: &str) -> Option<String> {
    STORE.value_json(&Esp, crate::defs::store(), index, language)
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
                    STORE.on_telegram(crate::defs::store(), t, now_s());
                }
            }
        }
    }
}
