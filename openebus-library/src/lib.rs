//! The device definition library (`definitions/`) for the adapter.
//!
//! - [`BASE`]: the general files of `adapter.toml` (standard eBUS messages,
//!   categories) as a static table: what the adapter has built in. Device
//!   types come as downloaded definitions (`ebus_decode::portable`,
//!   `ebus_decode::layout`) and are combined with it at run time.
//! - [`CATALOG`]: every device type of the definitions (name, title,
//!   description), so the adapter can offer them before they are installed.
//! - `LIBRARY` (feature `full`): general files plus every device file as one
//!   static table, as the adapter had it built in before; for tests and host
//!   tools.

#![no_std]

extern crate alloc;

/// A device type the definitions offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogEntry {
    /// `wolf/cha`
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
}

mod base {
    include!(concat!(env!("OUT_DIR"), "/base.rs"));
}
pub use base::BASE;

mod catalog {
    include!(concat!(env!("OUT_DIR"), "/catalog.rs"));
}
pub use catalog::CATALOG;

#[cfg(feature = "full")]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/library.rs"));
}
#[cfg(feature = "full")]
pub use generated::LIBRARY;

/// The catalog entry of type `name`.
pub fn catalog(name: &str) -> Option<&'static CatalogEntry> {
    CATALOG.iter().find(|e| e.name == name)
}

#[cfg(all(test, feature = "full"))]
mod tests;
