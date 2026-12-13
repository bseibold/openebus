//! The device definition library (`definitions/`) for the adapter, as
//! definition images (`ebus_decode::image`).
//!
//! - [`BASE`]: the general files of `adapter.toml` (standard eBUS messages,
//!   categories): what the adapter has built in. Device types come as
//!   downloaded images and are combined with it at run time
//!   (`ebus_decode::table::Library::new`).
//! - [`CATALOG`]: every device type of the definitions (name, title,
//!   description), so the adapter can offer them before they are installed.
//! - `LIBRARY` (feature `full`): general files plus every device file in one
//!   image; for tests and host tools.

#![no_std]

#[cfg(test)]
extern crate alloc;

/// A device type the definitions offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogEntry {
    /// `wolf/cha`
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
}

/// The image of the general definitions.
pub static BASE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/base.oedi"));

mod catalog {
    include!(concat!(env!("OUT_DIR"), "/catalog.rs"));
}
pub use catalog::CATALOG;

/// The image of the general definitions and every device type.
#[cfg(feature = "full")]
pub static LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/library.oedi"));

/// The catalog entry of type `name`.
pub fn catalog(name: &str) -> Option<&'static CatalogEntry> {
    CATALOG.iter().find(|e| e.name == name)
}

#[cfg(all(test, feature = "full"))]
mod tests;
