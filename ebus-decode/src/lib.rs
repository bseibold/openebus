//! Decoding of eBUS telegram data into named values.
//!
//! What the bytes of a telegram mean is described in a TOML file:
//!
//! ```toml
//! # Names of the bus participants, by address.
//! [devices]
//! 08 = "boiler"
//! 30 = "controller"
//!
//! # A message: matched by command (and optionally addresses and the first
//! # data bytes; `xx` in `data` matches any byte), with fields read from the
//! # request or response data.
//! [[message]]
//! name = "datetime"
//! pb = 0x07
//! sb = 0x00
//! fields = [
//!   { name = "outside_temp", at = 0, type = "data2b", unit = "°C" },
//!   { name = "hour", at = 4, type = "bcd" },
//! ]
//!
//! # A register set: a family of master-slave requests that differ only in a
//! # key following a fixed prefix of the request data; the response holds
//! # the value.
//! [[registers]]
//! name = "params"
//! pb = 0x50
//! sb = 0x22
//! prefix = "cc"
//! key = "u16"
//! value = { type = "i16", at = 0, invalid = 0x8000 }
//! unknown = "reg_{key}"      # store keys without entry under this name
//! entries = [
//!   { dst = 0x08, key = 0x000c, name = "outside_temp", factor = 0.1, unit = "°C" },
//! ]
//! ```
//!
//! A register set can also take its key and value from several commands,
//! e.g. reads (value in the response) and writes or broadcasts (value in the
//! request after the key):
//!
//! ```toml
//! [[registers]]
//! name = "register"
//! key = "u16"
//! commands = [
//!   { pb = 0x50, sb = 0x22, prefix = "cc" },
//!   { pb = 0x50, sb = 0x23, prefix = "xx", part = "request" },
//! ]
//! ```
//!
//! Entries match the destination address, or the sender of a broadcast.
//! Offsets (`at`) of request values count from the end of the key.
//!
//! Values can be grouped into categories for display: `[[category]]` lists
//! them in display order (`name`, `title`, `collapsed`), and `category` on a
//! field, a message (default for its fields), a register entry or a register
//! set (default for its entries; `unknown_category` for keys without entry)
//! assigns them. When categories are listed, only those may be used.
//!
//! Several register entries may share a key, e.g. to read single bits of a
//! status word: `{ key = 0x3079, name = "pump", type = "bit", bit = 0 }`
//! (bits 8..15 of a 16-bit value: `at = 1`).
//!
//! Numeric values can carry labels, e.g. `values = { 0 = "off", 1 = "on" }`;
//! the label of the raw value (before `factor`) is given with the reading.
//! `text = { en = "...", de = "..." }` describes a value in words.
//!
//! Texts shown to people (`text`, labels, category `title`) are either a
//! string (English) or a table by language, e.g.
//! `values = { 0 = { en = "off", de = "aus" } }`. English is the default:
//! `Reading::label` and `Category::title` are English, the other languages
//! come with [`Texts`].
//!
//! ## Device library
//!
//! Definitions of a device type can live in a file of their own, in a
//! library directory (one folder per manufacturer, e.g. `wolf/cha.toml`).
//! An installation file names the library and binds device types to bus
//! addresses:
//!
//! ```toml
//! library = "../definitions"      # relative to this file
//! include = ["categories", "standard/ebus"]   # library files used as they are
//!
//! [devices]
//! 08 = { name = "heatpump", type = "wolf/cha" }
//! 30 = "controller"
//! ```
//!
//! The messages and registers of a bound device file apply to telegrams to
//! that address (destination), and to broadcasts sent from it; register
//! entries in device files have no `dst`. A device file may start with
//! `[device]` (`title`, `description`). Register sets with the same command,
//! prefix and key type are merged across files. Categories are merged too:
//! included files first, then device files, then the installation file,
//! which can change the title or `collapsed` of a category or add new ones.
//! Messages are tried in this order: installation file, device files,
//! included files.
//!
//! Offsets (`at`) count data bytes, i.e. after the length byte `NN`.
//! Messages are tried in file order before register sets; the first match
//! wins. Values belong to a device: the message's `device` if given,
//! otherwise the slave for master-slave telegrams and the sender for the
//! others. Devices without a name are called `addr_<hex address>`.

//!
//! ## Features
//!
//! - `std` (default): loading TOML files and the owned API
//!   ([`Definitions`], [`Decoded`], [`Reading`]).
//! - Without it the crate is `no_std` + alloc: the compiled form
//!   ([`table::Library`]) and decoding with it, e.g. on the adapter with a
//!   library generated at build time.
//! - `codegen`: Rust source of a compiled library (`codegen::module`).

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[cfg(feature = "codegen")]
pub mod codegen;
mod compact;
pub mod layout;
#[cfg(feature = "std")]
mod load;
pub mod portable;
pub mod sort;
pub mod table;
mod types;

use ebus_protocol::symbols::{BROADCAST, is_master};

#[cfg(all(test, feature = "std"))]
use load::parse_hex;
#[cfg(feature = "std")]
pub use load::{Category, DEFAULT_LANGUAGE, Decoded, Definitions, LoadError, Reading, Texts};
pub use types::{DataType, Value};

/// The parts of a telegram that decoding looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    pub src: u8,
    pub dst: u8,
    pub pb: u8,
    pub sb: u8,
    pub data: &'a [u8],
    pub response: Option<&'a [u8]>,
}

impl Frame<'_> {
    fn is_master_slave(&self) -> bool {
        self.dst != BROADCAST && !is_master(self.dst)
    }
}

#[cfg(all(test, feature = "std"))]
mod tests;
