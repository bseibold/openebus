//! The test kit's HAL: the [`Mem`] ("flash") of the [`TestDevice`], with a
//! clock that only the kit's executor moves.
//!
//! [`Clock::sleep_ms`] does not advance time by itself (as [`Mem`]'s does):
//! it waits until the executor has moved the clock there. That lets the
//! background loops (updater, MQTT) and a request that waits for them run
//! side by side, in fake time.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::future::poll_fn;
use core::task::Poll;

use crate::hal::mem::Mem;
use crate::hal::{Button, Clock, Crypto, DefsFlash, FlashError, Key, Random, Storage, StoreError};

/// One boot's view of the hardware: the same [`Mem`] on every boot.
pub struct KitHal {
    pub(super) mem: Rc<Mem>,
    /// Times (fake milliseconds) something sleeps until.
    pub(super) timers: RefCell<Vec<u64>>,
}

impl KitHal {
    pub(super) fn new(mem: Rc<Mem>) -> Self {
        Self {
            mem,
            timers: RefCell::new(Vec::new()),
        }
    }

    /// Something waits for the clock to reach `at`.
    pub(super) fn wake_at(&self, at: u64) {
        self.timers.borrow_mut().push(at);
    }

    /// The next time something waits for, after now.
    pub(super) fn next_timer(&self) -> Option<u64> {
        let now = self.mem.now_ms();
        let mut timers = self.timers.borrow_mut();
        timers.retain(|&t| t > now);
        timers.iter().copied().min()
    }

    /// Where a confirmation waits for the button, for how long still.
    pub(super) fn set_confirm_waiting(&self, ms: Option<u64>) {
        self.mem
            .confirm_waiting
            .set(ms.map(|ms| self.mem.now_ms() + ms));
    }
}

impl Storage for KitHal {
    async fn get_u8(&self, key: Key) -> Option<u8> {
        self.mem.get_u8(key).await
    }
    async fn set_u8(&self, key: Key, value: u8) -> Result<(), StoreError> {
        self.mem.set_u8(key, value).await
    }
    async fn get_u32(&self, key: Key) -> Option<u32> {
        self.mem.get_u32(key).await
    }
    async fn set_u32(&self, key: Key, value: u32) -> Result<(), StoreError> {
        self.mem.set_u32(key, value).await
    }
    async fn get_str(&self, key: Key) -> Option<String> {
        self.mem.get_str(key).await
    }
    async fn set_str(&self, key: Key, value: &str) -> Result<(), StoreError> {
        self.mem.set_str(key, value).await
    }
    async fn get_bytes(&self, key: Key) -> Option<Vec<u8>> {
        self.mem.get_bytes(key).await
    }
    async fn set_bytes(&self, key: Key, value: &[u8]) -> Result<(), StoreError> {
        self.mem.set_bytes(key, value).await
    }
    async fn delete(&self, key: Key) -> Result<(), StoreError> {
        self.mem.delete(key).await
    }
}

impl Clock for KitHal {
    fn now_ms(&self) -> u64 {
        self.mem.now_ms()
    }

    async fn sleep_ms(&self, ms: u64) {
        let wake = self.mem.now_ms() + ms;
        if ms > 0 {
            self.wake_at(wake);
        }
        poll_fn(|_| {
            if self.mem.now_ms() >= wake {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

impl Random for KitHal {
    fn random16(&self) -> [u8; 16] {
        self.mem.random16()
    }
}

impl Crypto for KitHal {}

impl Button for KitHal {
    fn has_button(&self) -> bool {
        self.mem.has_button()
    }

    fn confirm_waiting_ms(&self) -> Option<u64> {
        self.mem
            .confirm_waiting
            .get()
            .and_then(|until| until.checked_sub(self.mem.now_ms()))
            .filter(|&ms| ms > 0)
    }
}

impl DefsFlash for KitHal {
    fn defs_size(&self) -> Option<u32> {
        self.mem.defs_size()
    }
    fn defs_sector_size(&self) -> u32 {
        self.mem.defs_sector_size()
    }
    fn defs_erase(&self, offset: u32) -> Result<(), FlashError> {
        self.mem.defs_erase(offset)
    }
    fn defs_write(&self, offset: u32, bytes: &[u8]) -> Result<(), FlashError> {
        self.mem.defs_write(offset, bytes)
    }
    fn defs_invalidate(&self) {
        self.mem.defs_invalidate();
    }
    fn defs_copy(&self, offset: u32, out: &mut [u8]) -> Result<(), FlashError> {
        self.mem.defs_copy(offset, out)
    }
    fn defs_map(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
        self.mem.defs_map(offset, len)
    }
}
