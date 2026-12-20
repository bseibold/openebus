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

/// Everything the device logic needs.
pub trait Hal: Storage + Clock + Random + Crypto + Button {}

impl<T: Storage + Clock + Random + Crypto + Button> Hal for T {}
