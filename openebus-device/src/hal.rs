//! The hardware abstraction layer: the small traits the device logic needs
//! from the hardware. The firmware implements them for the ESP32
//! (`firmware/src/hal.rs`), [`mem`] implements them in RAM for tests and the
//! host simulator. The state and logic built on them ([`crate::config`],
//! [`crate::auth`], [`crate::ownerkeys`]) take the implementation as a
//! parameter of their methods and never store it.

use alloc::string::String;

#[cfg(any(test, feature = "mem"))]
pub mod mem;

/// What is stored persistently (the firmware maps each to its NVS key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    /// The settings (`u8` each).
    Address,
    TxEnabled,
    Lockout,
    Retries,
    /// The stored key derived from the web password (text).
    WebPassword,
    /// Whether plain passwords are accepted (`u8`, 0 or 1; absent: allowed).
    AllowPlain,
    /// The owner keys (text).
    OwnerKeys,
    /// The devices bound to addresses (JSON text, `values::DeviceSetting`).
    Devices,
}

/// A value could not be stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreError;

impl core::fmt::Display for StoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("value could not be stored")
    }
}

/// Persistent typed key-value storage (NVS on the device). A value read as
/// the wrong type, or a missing one, is `None`.
#[allow(async_fn_in_trait, reason = "used with concrete types only")]
pub trait Storage {
    async fn get_u8(&self, key: Key) -> Option<u8>;
    async fn set_u8(&self, key: Key, value: u8) -> Result<(), StoreError>;
    async fn get_str(&self, key: Key) -> Option<String>;
    async fn set_str(&self, key: Key, value: &str) -> Result<(), StoreError>;
    /// Removes a value (removing a missing one is fine).
    async fn delete(&self, key: Key) -> Result<(), StoreError>;
}

/// Time.
#[allow(async_fn_in_trait, reason = "used with concrete types only")]
pub trait Clock {
    /// Milliseconds since boot.
    fn now_ms(&self) -> u64;
    async fn sleep_ms(&self, ms: u64);
}

/// A random number generator that is good enough for session ids and nonces.
pub trait Random {
    fn random16(&self) -> [u8; 16];
}

/// Faster implementations of what takes long in software.
#[allow(async_fn_in_trait, reason = "used with concrete types only")]
pub trait Crypto {
    /// PBKDF2-HMAC-SHA-256 (one block of output) with a hardware
    /// accelerator; `None` if there is none (the caller derives in software).
    async fn pbkdf2(&self, password: &[u8], salt: &[u8], iterations: u32) -> Option<[u8; 32]> {
        let _ = (password, salt, iterations);
        None
    }
}

/// The button that confirms things (a login, an upload, an owner key).
pub trait Button {
    fn has_button(&self) -> bool;
    /// Milliseconds a confirmation (an upload or a new owner key) still
    /// waits for the press.
    fn confirm_waiting_ms(&self) -> Option<u64>;
}

/// The flash partition `defs` could not be read or written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlashError;

impl core::fmt::Display for FlashError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("flash access failed")
    }
}

/// The flash partition `defs`, which holds the downloaded device
/// definitions (the records of [`crate::defs`]). Offsets are bytes from the
/// start of the partition.
///
/// The library borrows names, tables and texts of the definition images
/// straight from where the partition is mapped into memory
/// ([`Self::defs_map`]), without copying them to the heap; so the memory
/// behind a returned `&'static [u8]` must never change while the program
/// runs. This is the soundness argument, and the callers keep to it
/// ([`crate::defs::Store`]):
///
/// - Bytes are written only into free space: sectors that belong to no
///   record (erased at boot, or never used), and, into a record's header,
///   its two state words (`complete`, `obsolete`). The state words are
///   outside the image of a record, which is the only part [`Self::defs_map`]
///   is asked for.
/// - Sectors of obsolete records are erased only at boot, before anything
///   has read them (before the first [`Self::defs_map`] of the run). A removed
///   or replaced record stays where it is, and in use by the running library,
///   until the next boot.
/// - Everything that may change (headers, the check after a write) is read by
///   copying ([`Self::defs_copy`]), never through a mapped slice.
///
/// An implementation may check the rules (the in-memory one does, and
/// panics on a violation: it is a bug of the caller).
pub trait DefsFlash {
    /// Size of the partition in bytes; `None` without one (an adapter on an
    /// old partition table, or a chip where it cannot be mapped).
    fn defs_size(&self) -> Option<u32>;

    /// Bytes of an erase unit (4096 on the ESP32).
    fn defs_sector_size(&self) -> u32;

    /// Erases the sector at `offset` (a multiple of the sector size): all
    /// bytes become `0xff`.
    fn defs_erase(&self, offset: u32) -> Result<(), FlashError>;

    /// Writes `bytes` at `offset` without erasing: bits only go from 1 to 0
    /// (so a state word goes from `FFFFFFFF` to `0`, and written bytes are
    /// lost unless the sector is erased). `offset` and the length are
    /// multiples of 4. Call [`Self::defs_invalidate`] after the last write of
    /// a series.
    fn defs_write(&self, offset: u32, bytes: &[u8]) -> Result<(), FlashError>;

    /// Drops what the cache holds of the partition after writes: reads show
    /// the new bytes.
    fn defs_invalidate(&self);

    /// Copies the current contents at `offset` into `out`.
    fn defs_copy(&self, offset: u32, out: &mut [u8]) -> Result<(), FlashError>;

    /// The bytes `offset..offset + len` in place, to borrow from for the
    /// rest of the run. Only for what is never written or erased again in
    /// this run (see above: the image of a complete record). `None` if the
    /// range is outside the partition.
    fn defs_map(&self, offset: u32, len: u32) -> Option<&'static [u8]>;
}

/// Everything the device logic needs.
pub trait Hal: Storage + Clock + Random + Crypto + Button + DefsFlash {}

impl<T: Storage + Clock + Random + Crypto + Button + DefsFlash> Hal for T {}
