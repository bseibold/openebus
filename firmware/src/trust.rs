//! The keys this firmware trusts: the compiled-in keys
//! ([`crate::image::TRUSTED_KEYS`], [`crate::image::DEFINITIONS_KEYS`] for
//! device definitions) and the owner keys from the settings
//! (`openebus_device::ownerkeys`), for uploads, server updates and the boot
//! self-check. Adding an owner key over the network needs the button
//! (`http.rs`); the console adds without (physical access already).

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use critical_section::Mutex;
use esp_hal_wifimanager::Key;
use log::{info, warn};
use openebus_device::ownerkeys::{OwnerKey, OwnerKeyError, OwnerKeys};

use crate::config;
use crate::image::{DEFINITIONS_KEYS, TRUSTED_KEY_NAMES, TRUSTED_KEYS};

const KEY: Key = Key::from_str("oe_owner_keys");

static OWNER: Mutex<RefCell<OwnerKeys>> = Mutex::new(RefCell::new(OwnerKeys::new()));

/// Loads the owner keys (before the self-check runs).
pub async fn load() {
    let Some(nvs) = config::nvs() else {
        return;
    };
    if let Ok(text) = nvs.get::<String>(&KEY).await {
        let keys = OwnerKeys::parse(&text);
        for (slot, key) in keys.iter() {
            info!("owner key {slot}: {}", key.name);
        }
        critical_section::with(|cs| *OWNER.borrow_ref_mut(cs) = keys);
    }
}

async fn save(keys: &OwnerKeys) -> Result<(), &'static str> {
    let nvs = config::nvs().ok_or("no settings storage")?;
    let text = keys.to_text();
    let result = if text.is_empty() {
        nvs.delete(&KEY).await
    } else {
        nvs.set(&KEY, text.as_str()).await
    };
    result.map_err(|e| {
        warn!("owner keys: could not save: {e:?}");
        "could not save the owner keys"
    })
}

/// The owner keys.
pub fn owner_keys() -> Vec<(usize, OwnerKey)> {
    critical_section::with(|cs| {
        OWNER
            .borrow_ref(cs)
            .iter()
            .map(|(slot, k)| (slot, k.clone()))
            .collect()
    })
}

/// The trusted key ids: compiled-in, then one per owner slot.
pub fn keys() -> Vec<[u8; 32]> {
    critical_section::with(|cs| OWNER.borrow_ref(cs).trusted(&TRUSTED_KEYS))
}

/// The key ids trusted for device definitions: the compiled-in definitions
/// keys, then the owner keys (an owner may sign definitions of their own).
pub fn definitions_keys() -> Vec<[u8; 32]> {
    critical_section::with(|cs| OWNER.borrow_ref(cs).trusted(&DEFINITIONS_KEYS))
}

/// Names in the order of [`keys`].
pub fn names() -> Vec<String> {
    critical_section::with(|cs| OWNER.borrow_ref(cs).trusted_names(&TRUSTED_KEY_NAMES))
}

/// Calls `f` with [`keys`] and [`names`] as slices.
pub fn with_keys<R>(f: impl FnOnce(&[[u8; 32]], &[&str]) -> R) -> R {
    let (ids, names) = (keys(), names());
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    f(&ids, &names)
}

/// Whether `id` could be added now (the slot it would get).
pub fn check_add(id: &[u8; 32], name: &str) -> Result<usize, OwnerKeyError> {
    critical_section::with(|cs| OWNER.borrow_ref(cs).check_add(id, name, &TRUSTED_KEYS))
}

/// Trusts an owner key (the caller made sure the owner confirmed it).
pub async fn add(id: [u8; 32], name: &str) -> Result<usize, String> {
    let mut keys = critical_section::with(|cs| OWNER.borrow_ref(cs).clone());
    let slot = keys
        .add(id, name, &TRUSTED_KEYS)
        .map_err(|e| String::from(e.message()))?;
    save(&keys).await.map_err(String::from)?;
    critical_section::with(|cs| *OWNER.borrow_ref_mut(cs) = keys);
    warn!("owner key added in slot {slot}: {name}");
    Ok(slot)
}

/// No longer trusts the owner key in `slot`.
pub async fn remove(slot: usize) -> Result<OwnerKey, String> {
    let mut keys = critical_section::with(|cs| OWNER.borrow_ref(cs).clone());
    let key = keys.remove(slot).map_err(|e| String::from(e.message()))?;
    save(&keys).await.map_err(String::from)?;
    critical_section::with(|cs| *OWNER.borrow_ref_mut(cs) = keys);
    warn!("owner key removed from slot {slot}: {}", key.name);
    Ok(key)
}
