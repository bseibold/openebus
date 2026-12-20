//! The keys this firmware trusts: the compiled-in keys
//! ([`crate::image::TRUSTED_KEYS`], [`crate::image::DEFINITIONS_KEYS`] for
//! device definitions) and the owner keys from the settings
//! (`openebus_device::ownerkeys`), for uploads, server updates and the boot
//! self-check. Adding an owner key over the network needs the button
//! (`http.rs`); the console adds without (physical access already).

use alloc::string::String;
use alloc::vec::Vec;

use openebus_device::ownerkeys::{OwnerKey, OwnerKeyError, Store};

use crate::hal::Esp;
use crate::image::{DEFINITIONS_KEYS, TRUSTED_KEY_NAMES, TRUSTED_KEYS};

static STORE: Store = Store::new(&TRUSTED_KEYS, &TRUSTED_KEY_NAMES, &DEFINITIONS_KEYS);

/// The keys store, for `crate::updates`.
pub fn store() -> &'static Store {
    &STORE
}

/// Loads the owner keys (before the self-check runs).
pub async fn load() {
    STORE.load(&Esp).await;
}

/// The owner keys.
pub fn owner_keys() -> Vec<(usize, OwnerKey)> {
    STORE.owner_keys()
}

/// The trusted key ids: compiled-in, then one per owner slot.
pub fn keys() -> Vec<[u8; 32]> {
    STORE.keys()
}

/// The key ids trusted for device definitions: the compiled-in definitions
/// keys, then the owner keys (an owner may sign definitions of their own).
pub fn definitions_keys() -> Vec<[u8; 32]> {
    STORE.definitions_keys()
}

/// Names in the order of [`keys`].
pub fn names() -> Vec<String> {
    STORE.names()
}

/// Calls `f` with [`keys`] and [`names`] as slices.
pub fn with_keys<R>(f: impl FnOnce(&[[u8; 32]], &[&str]) -> R) -> R {
    STORE.with_keys(f)
}

/// Whether `id` could be added now (the slot it would get).
pub fn check_add(id: &[u8; 32], name: &str) -> Result<usize, OwnerKeyError> {
    STORE.check_add(id, name)
}

/// Trusts an owner key (the caller made sure the owner confirmed it).
pub async fn add(id: [u8; 32], name: &str) -> Result<usize, String> {
    STORE.add(&Esp, id, name).await
}

/// No longer trusts the owner key in `slot`.
pub async fn remove(slot: usize) -> Result<OwnerKey, String> {
    STORE.remove(&Esp, slot).await
}
