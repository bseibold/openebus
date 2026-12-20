//! Downloaded device definitions in the `defs` partition: the state and the
//! logic are `openebus_device::defs::Store` (read its documentation first),
//! the partition itself is reached through the HAL (`crate::hal`, with
//! `crate::flashmap` and `crate::flash`). Here: the instance, the glue with
//! the device bindings (`crate::values`), the migration check and the
//! downloads from the update server (`crate::updates`).

use alloc::string::String;
use alloc::vec::Vec;

use ebus_decode::table::Library;
use log::info;
use openebus_device::defs::CatalogEntry;
pub use openebus_device::defs::{InstallOutcome, Source, Store};
use openebus_library::BASE;

use crate::hal::Esp;

static STORE: Store = Store::new(BASE);

/// The definitions store, for `crate::values`.
pub fn store() -> &'static Store {
    &STORE
}

/// The library to decode with: the built-in general definitions and the
/// installed device definitions.
pub fn library() -> &'static Library<'static> {
    STORE.library()
}

/// Reads the records at boot, erases what is not used, builds the library.
/// Call after `flashmap::init`.
pub fn init() {
    STORE.init(&Esp);
}

/// Type `name` is installed.
pub fn is_installed(name: &str) -> bool {
    STORE.is_installed(name)
}

/// An install or removal is running.
pub fn busy() -> bool {
    STORE.busy()
}

/// Installs a definition file (replacing an older version of the same
/// type): a definition image, signed (`openebus definitions build`) or, if
/// uploaded, also bare. The library is rebuilt and the devices bound again.
pub async fn install(file: &[u8], source: Source) -> Result<InstallOutcome, String> {
    let trusted = crate::trust::definitions_keys();
    let outcome = STORE.install(&Esp, &trusted, file, source, ready).await?;
    if matches!(outcome, InstallOutcome::Installed { .. }) {
        crate::values::library_changed();
    }
    Ok(outcome)
}

/// The partition may be written now.
fn ready() -> Result<(), String> {
    if crate::migrate::busy() {
        return Err("the partition table is being migrated, try again later".into());
    }
    Ok(())
}

/// Removes type `name` (its space is free after the next restart).
pub fn remove(name: &str) -> Result<(), String> {
    STORE.remove(&Esp, name)?;
    crate::values::library_changed();
    Ok(())
}

/// Marks every installed definition obsolete (factory reset): they are
/// erased at the next boot, and used until then.
pub fn forget_all() {
    STORE.forget_all(&Esp);
}

// ---------------------------------------------------------------------------
// Downloads and status

/// Downloads of `types` failed.
pub fn download_failed(types: &[String], why: &str) {
    STORE.download_failed(types, why);
}

/// Installs a file the update task fetched for type `name`.
pub async fn install_downloaded(name: &str, file: &[u8]) {
    let trusted = crate::trust::definitions_keys();
    let outcome = STORE
        .install_downloaded(&Esp, &trusted, name, file, ready)
        .await;
    if matches!(outcome, Some(InstallOutcome::Installed { .. })) {
        crate::values::library_changed();
    }
}

/// Bound device types that are neither installed nor failed for good: what
/// the update task fetches.
pub fn missing() -> Vec<String> {
    crate::values::missing_types()
        .into_iter()
        .filter(|t| openebus_device::defs::valid_type_name(t))
        .collect()
}

/// After new bindings: fetches the missing definitions now (else the update
/// task tries again later).
pub fn request_missing() {
    let missing = missing();
    if missing.is_empty() {
        return;
    }
    if let Err(e) = crate::updates::definitions_now(missing) {
        info!("defs: download not started now ({e:?}), later");
    }
}

/// `GET /api/definitions`.
pub fn status_json() -> String {
    STORE.status_json(&Esp, crate::values::missing_types())
}

/// Stores the catalog the update server offers.
pub fn set_catalog(types: Vec<CatalogEntry>) {
    STORE.set_catalog(&Esp, types);
}

/// The catalog could not be fetched (asked again after a while).
pub fn catalog_failed() {
    STORE.catalog_failed(&Esp);
}

/// Whether the catalog should be fetched: missing or older than
/// [`openebus_device::defs::CATALOG_MAX_AGE_SECS`], and no fetch failed in
/// the last minutes.
pub fn catalog_stale() -> bool {
    STORE.catalog_stale(&Esp)
}

/// `GET /api/library`: the device types the update server offers
/// (installed or not) and installed types not among them, with
/// `installed`; `catalog` is false while the server's list is unknown (no
/// server, not reachable yet).
pub fn library_json() -> String {
    STORE.library_json()
}
