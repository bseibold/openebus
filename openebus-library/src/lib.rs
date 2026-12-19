//! The adapter's built-in definitions as a definition image
//! (`ebus_decode::image`): [`BASE`], the general files of `adapter.toml`
//! (`base/`: standard eBUS messages, display categories). Device types come
//! from the definitions repository as downloaded images and are combined
//! with it at run time (`ebus_decode::table::Library::new`).

#![no_std]

#[cfg(test)]
extern crate alloc;

/// The image of the general definitions.
pub static BASE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/base.oedi"));

#[cfg(test)]
mod tests;
