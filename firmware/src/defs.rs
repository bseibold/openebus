//! Downloaded device definitions in the `defs` partition: the state and the
//! logic are `openebus_device::defs::Store` (read its documentation first),
//! the partition itself is reached through the HAL (`crate::hal`, with
//! `crate::flashmap` and `crate::flash`). Here: the instance, the glue with
//! the device bindings (`crate::values`), the migration check and the
//! downloads from the update server (`crate::updates`).

use ebus_decode::table::Library;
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

/// An install or removal is running.
pub fn busy() -> bool {
    STORE.busy()
}

/// Marks every installed definition obsolete (factory reset): they are
/// erased at the next boot, and used until then.
pub fn forget_all() {
    STORE.forget_all(&Esp);
}

// ---------------------------------------------------------------------------
// Downloads and status
