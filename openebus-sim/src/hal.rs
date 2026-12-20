//! The simulated adapter's hardware: storage in RAM that outlives reboots
//! ([`Mem`], "flash"), real time and randomness, a button.

use std::rc::Rc;
use std::time::Instant;

use openebus_device::hal::mem::Mem;
use openebus_device::hal::{
    Button, Clock, Crypto, DefsFlash, FlashError, Key, Random, Storage, StoreError,
};

/// One boot's view of the hardware: the same [`Mem`] on every boot, a clock
/// that starts at the boot.
#[derive(Clone)]
pub struct SimHal {
    mem: Rc<Mem>,
    boot: Instant,
}

impl SimHal {
    pub fn new(mem: Rc<Mem>) -> Self {
        // what the run before borrowed from the `defs` partition is dead
        mem.reboot();
        mem.button.set(true);
        mem.confirm_waiting.set(None);
        Self {
            mem,
            boot: Instant::now(),
        }
    }

    /// The instant [`Clock::now_ms`] counts from.
    pub fn boot(&self) -> Instant {
        self.boot
    }

    /// Where a confirmation waits for the button, for how long still.
    pub fn set_confirm_waiting(&self, ms: Option<u64>) {
        self.mem
            .confirm_waiting
            .set(ms.map(|ms| self.now_ms() + ms));
    }
}

impl Storage for SimHal {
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

impl Clock for SimHal {
    fn now_ms(&self) -> u64 {
        self.boot.elapsed().as_millis() as u64
    }

    async fn sleep_ms(&self, ms: u64) {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

impl Random for SimHal {
    fn random16(&self) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the system has a random number generator");
        bytes
    }
}

/// No accelerator: the software derivation is used.
impl Crypto for SimHal {}

impl Button for SimHal {
    fn has_button(&self) -> bool {
        true
    }

    fn confirm_waiting_ms(&self) -> Option<u64> {
        self.mem
            .confirm_waiting
            .get()
            .and_then(|until| until.checked_sub(self.now_ms()))
            .filter(|&ms| ms > 0)
    }
}

/// The `defs` partition is the one of the [`Mem`]: it keeps its contents
/// over reboots, and refuses (panics) to change what a library of this run
/// borrows from it.
impl DefsFlash for SimHal {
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
