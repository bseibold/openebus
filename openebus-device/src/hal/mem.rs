//! A [`Hal`](super::Hal) in RAM, for tests and the host simulator: storage
//! in a map, a fake clock that [`Clock::sleep_ms`] advances (nothing waits),
//! a deterministic random generator, a button that can be switched.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use core::cell::{Cell, RefCell};

use super::{Button, Clock, Crypto, Key, Random, Storage, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    U8(u8),
    Str(String),
}

/// The in-memory HAL.
#[derive(Default)]
pub struct Mem {
    values: RefCell<BTreeMap<Key, Value>>,
    /// Writes fail (reading still works).
    pub fail_writes: Cell<bool>,
    now: Cell<u64>,
    counter: Cell<u64>,
    /// The board has a button.
    pub button: Cell<bool>,
    /// A confirmation waits for the press, for this long.
    pub confirm_waiting: Cell<Option<u64>>,
}

impl Mem {
    pub fn new() -> Self {
        Self::default()
    }

    /// Advances the clock.
    pub fn advance_ms(&self, ms: u64) {
        self.now.set(self.now.get() + ms);
    }

    /// The stored text, if any.
    pub fn text(&self, key: Key) -> Option<String> {
        match self.values.borrow().get(&key) {
            Some(Value::Str(s)) => Some(s.clone()),
            _ => None,
        }
    }

    /// The stored byte, if any.
    pub fn byte(&self, key: Key) -> Option<u8> {
        match self.values.borrow().get(&key) {
            Some(Value::U8(v)) => Some(*v),
            _ => None,
        }
    }

    /// Puts a byte in the storage directly.
    pub fn put_u8(&self, key: Key, value: u8) {
        self.values.borrow_mut().insert(key, Value::U8(value));
    }

    /// Puts a text in the storage directly.
    pub fn put_str(&self, key: Key, value: &str) {
        self.values
            .borrow_mut()
            .insert(key, Value::Str(value.to_string()));
    }

    fn write(&self, key: Key, value: Value) -> Result<(), StoreError> {
        if self.fail_writes.get() {
            return Err(StoreError);
        }
        self.values.borrow_mut().insert(key, value);
        Ok(())
    }
}

impl Storage for Mem {
    async fn get_u8(&self, key: Key) -> Option<u8> {
        self.byte(key)
    }

    async fn set_u8(&self, key: Key, value: u8) -> Result<(), StoreError> {
        self.write(key, Value::U8(value))
    }

    async fn get_str(&self, key: Key) -> Option<String> {
        self.text(key)
    }

    async fn set_str(&self, key: Key, value: &str) -> Result<(), StoreError> {
        self.write(key, Value::Str(value.to_string()))
    }

    async fn delete(&self, key: Key) -> Result<(), StoreError> {
        if self.fail_writes.get() {
            return Err(StoreError);
        }
        self.values.borrow_mut().remove(&key);
        Ok(())
    }
}

impl Clock for Mem {
    fn now_ms(&self) -> u64 {
        self.now.get()
    }

    async fn sleep_ms(&self, ms: u64) {
        self.advance_ms(ms);
    }
}

impl Random for Mem {
    /// Different on every call (a counter through a mixing function), the
    /// same on every run.
    fn random16(&self) -> [u8; 16] {
        let n = self.counter.get() + 1;
        self.counter.set(n);
        let mut out = [0u8; 16];
        for (i, chunk) in out.chunks_mut(8).enumerate() {
            let mut x = n.wrapping_mul(2).wrapping_add(i as u64 + 1);
            x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            x ^= x >> 29;
            x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x ^= x >> 32;
            chunk.copy_from_slice(&x.to_le_bytes());
        }
        out
    }
}

/// No accelerator: the software derivation is used.
impl Crypto for Mem {}

impl Button for Mem {
    fn has_button(&self) -> bool {
        self.button.get()
    }

    fn confirm_waiting_ms(&self) -> Option<u64> {
        self.confirm_waiting.get()
    }
}
