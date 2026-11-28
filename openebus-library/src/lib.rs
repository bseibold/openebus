//! The device definition library (`definitions/`) compiled into a static
//! table ([`LIBRARY`]), so the adapter decodes telegrams without loading
//! files: the general files of `adapter.toml` are used as they are, every
//! device file is a device type ([`ebus_decode::table::Library::types`]),
//! bound to bus addresses at run time ([`ebus_decode::table::Device`]).

#![no_std]

extern crate alloc;

mod generated {
    include!(concat!(env!("OUT_DIR"), "/library.rs"));
}
pub use generated::LIBRARY;

#[cfg(test)]
mod tests;
