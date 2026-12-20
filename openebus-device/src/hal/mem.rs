//! A [`Hal`](super::Hal) in RAM, for tests and the host simulator: storage
//! in a map, a fake clock that [`Clock::sleep_ms`] advances (nothing waits),
//! a deterministic random generator, a button that can be switched.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, OnceCell, RefCell};

mod net;

pub use net::{MemNet, MemReader, MemSink, MemSlot, MemStream, MemWriter, Request, ok};

use super::{Button, Clock, Crypto, DefsFlash, FlashError, Key, Random, Storage, StoreError};

/// Size of the simulated `defs` partition: the one of the 4 MB layout of
/// the firmware (`firmware/partitions.csv`).
pub const DEFS_SIZE: u32 = 0x2E000;
const DEFS_SECTOR: u32 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    U8(u8),
    U32(u32),
    Str(String),
    Bytes(Vec<u8>),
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
    defs: Defs,
}

impl Mem {
    pub fn new() -> Self {
        Self::default()
    }

    /// A device whose `defs` partition has `size` bytes (a multiple of the
    /// sector size); 0: none, as on an old partition table.
    pub fn with_defs_size(size: u32) -> Self {
        assert!(size.is_multiple_of(DEFS_SECTOR));
        Self {
            defs: Defs::new(size),
            ..Self::default()
        }
    }

    /// Sectors of the `defs` partition that are not erased (hold something).
    pub fn defs_used_sectors(&self) -> usize {
        let size = self.defs.size as usize;
        if size == 0 {
            return 0;
        }
        // SAFETY: reads only, inside the buffer
        let all = unsafe { core::slice::from_raw_parts(self.defs.ptr(), size) };
        all.chunks(DEFS_SECTOR as usize)
            .filter(|s| s.iter().any(|&b| b != 0xff))
            .count()
    }

    /// A reboot: what was borrowed from the `defs` partition in the run
    /// before is dead (the new run never sees it; a library built from it
    /// stays leaked and unused), so erasing is allowed again until the first
    /// [`DefsFlash::defs_map`] of the new run. The contents stay.
    pub fn reboot(&self) {
        self.defs.mapped.borrow_mut().clear();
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

    /// The stored bytes, if any.
    pub fn bytes(&self, key: Key) -> Option<Vec<u8>> {
        match self.values.borrow().get(&key) {
            Some(Value::Bytes(b)) => Some(b.clone()),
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

    /// The stored word, if any.
    pub fn word(&self, key: Key) -> Option<u32> {
        match self.values.borrow().get(&key) {
            Some(Value::U32(v)) => Some(*v),
            _ => None,
        }
    }

    /// Puts a word in the storage directly.
    pub fn put_u32(&self, key: Key, value: u32) {
        self.values.borrow_mut().insert(key, Value::U32(value));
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

    async fn get_u32(&self, key: Key) -> Option<u32> {
        match self.values.borrow().get(&key) {
            Some(Value::U32(v)) => Some(*v),
            _ => None,
        }
    }

    async fn set_u32(&self, key: Key, value: u32) -> Result<(), StoreError> {
        self.write(key, Value::U32(value))
    }

    async fn get_str(&self, key: Key) -> Option<String> {
        self.text(key)
    }

    async fn set_str(&self, key: Key, value: &str) -> Result<(), StoreError> {
        self.write(key, Value::Str(value.to_string()))
    }

    async fn get_bytes(&self, key: Key) -> Option<Vec<u8>> {
        self.bytes(key)
    }

    async fn set_bytes(&self, key: Key, value: &[u8]) -> Result<(), StoreError> {
        self.write(key, Value::Bytes(value.to_vec()))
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

/// The `defs` partition in RAM.
///
/// The buffer is allocated on first use and leaked (never freed), so that
/// [`DefsFlash::defs_map`] can hand out `&'static [u8]` into it as the
/// mapped flash does. It is accessed through a raw pointer only, never
/// through a `&mut` to it, and the slices handed out are of single regions
/// (one image each, not the whole partition): the regions handed out are
/// remembered, and a write or erase that touches one panics. So no byte is
/// modified while a reference to it exists, which is what the trait
/// requires of its users and what makes the `unsafe` blocks below sound; a
/// test that breaks the rule fails loudly instead of reading changed
/// memory. (Handing out the whole partition at once, as the mapped flash
/// does, could not be checked: every write would be a write under a live
/// shared reference.)
struct Defs {
    size: u32,
    buf: OnceCell<*mut u8>,
    /// Regions (start, end) handed out by `defs_map` in this run.
    mapped: RefCell<Vec<(u32, u32)>>,
}

impl Default for Defs {
    fn default() -> Self {
        Self::new(DEFS_SIZE)
    }
}

impl Defs {
    fn new(size: u32) -> Self {
        Self {
            size,
            buf: OnceCell::new(),
            mapped: RefCell::new(Vec::new()),
        }
    }

    fn ptr(&self) -> *mut u8 {
        *self.buf.get_or_init(|| {
            let bytes = alloc::vec![0xffu8; self.size as usize].into_boxed_slice();
            Box::into_raw(bytes).cast::<u8>()
        })
    }

    fn range(&self, offset: u32, len: usize) -> Result<(u32, u32), FlashError> {
        let end = u32::try_from(len)
            .ok()
            .and_then(|len| offset.checked_add(len))
            .filter(|&end| end <= self.size)
            .ok_or(FlashError)?;
        Ok((offset, end))
    }

    /// Panics if `start..end` is a region handed out in this run.
    fn assert_unmapped(&self, what: &str, start: u32, end: u32) {
        if let Some((s, e)) = self
            .mapped
            .borrow()
            .iter()
            .find(|&&(s, e)| start < e && s < end)
        {
            panic!(
                "defs: {what} {start:#x}..{end:#x} overlaps {s:#x}..{e:#x}, which was handed out \
                 by defs_map and may still be read (obsolete records may only be erased at boot)"
            );
        }
    }
}

impl DefsFlash for Mem {
    fn defs_size(&self) -> Option<u32> {
        (self.defs.size > 0).then_some(self.defs.size)
    }

    fn defs_sector_size(&self) -> u32 {
        DEFS_SECTOR
    }

    fn defs_erase(&self, offset: u32) -> Result<(), FlashError> {
        if self.fail_writes.get() || !offset.is_multiple_of(DEFS_SECTOR) {
            return Err(FlashError);
        }
        let (start, end) = self.defs.range(offset, DEFS_SECTOR as usize)?;
        self.defs.assert_unmapped("erase", start, end);
        // SAFETY: inside the buffer (checked by `range`); no reference to
        // these bytes exists (`assert_unmapped`).
        unsafe {
            self.defs
                .ptr()
                .add(start as usize)
                .write_bytes(0xff, DEFS_SECTOR as usize)
        };
        Ok(())
    }

    fn defs_write(&self, offset: u32, bytes: &[u8]) -> Result<(), FlashError> {
        if self.fail_writes.get() || !offset.is_multiple_of(4) || !bytes.len().is_multiple_of(4) {
            return Err(FlashError);
        }
        let (start, end) = self.defs.range(offset, bytes.len())?;
        self.defs.assert_unmapped("write", start, end);
        let base = self.defs.ptr();
        for (i, &b) in bytes.iter().enumerate() {
            // SAFETY: as in `defs_erase`. A write can only clear bits.
            unsafe {
                let p = base.add(start as usize + i);
                p.write(p.read() & b);
            }
        }
        Ok(())
    }

    fn defs_invalidate(&self) {}

    fn defs_copy(&self, offset: u32, out: &mut [u8]) -> Result<(), FlashError> {
        let (start, _) = self.defs.range(offset, out.len())?;
        // SAFETY: inside the buffer; reads only (`out` is not part of it).
        unsafe {
            self.defs
                .ptr()
                .add(start as usize)
                .copy_to_nonoverlapping(out.as_mut_ptr(), out.len());
        }
        Ok(())
    }

    fn defs_map(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
        let (start, end) = self.defs.range(offset, len as usize).ok()?;
        let mut mapped = self.defs.mapped.borrow_mut();
        if !mapped.contains(&(start, end)) {
            mapped.push((start, end));
        }
        // SAFETY: inside the buffer, which is never freed; nothing writes
        // into `start..end` from now on in this run (`assert_unmapped`
        // panics before it could, until `reboot` ends the run).
        Some(unsafe {
            core::slice::from_raw_parts(self.defs.ptr().add(start as usize), len as usize)
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn defs_partition_acts_like_nor_flash() {
        let mem = Mem::with_defs_size(2 * DEFS_SECTOR);
        assert_eq!(mem.defs_size(), Some(2 * DEFS_SECTOR));
        let mut b = [0u8; 8];
        mem.defs_copy(0, &mut b).unwrap();
        assert_eq!(b, [0xff; 8]);
        // writes only clear bits
        mem.defs_write(0, &[0x0f, 0xf0, 0xff, 0xff]).unwrap();
        mem.defs_write(0, &[0xf3, 0xff, 0x00, 0xff]).unwrap();
        mem.defs_copy(0, &mut b).unwrap();
        assert_eq!(b[..4], [0x03, 0xf0, 0x00, 0xff]);
        assert_eq!(mem.defs_used_sectors(), 1);
        // words only, inside the partition
        assert_eq!(mem.defs_write(2, &[0; 4]), Err(FlashError));
        assert_eq!(mem.defs_write(0, &[0; 3]), Err(FlashError));
        assert_eq!(mem.defs_write(2 * DEFS_SECTOR, &[0; 4]), Err(FlashError));
        assert_eq!(mem.defs_erase(4), Err(FlashError));
        assert_eq!(mem.defs_erase(2 * DEFS_SECTOR), Err(FlashError));
        mem.defs_erase(0).unwrap();
        assert_eq!(mem.defs_used_sectors(), 0);
        assert!(mem.defs_map(DEFS_SECTOR, DEFS_SECTOR + 1).is_none());
    }

    #[test]
    fn mapped_regions_are_protected_until_the_reboot() {
        let mem = Mem::with_defs_size(2 * DEFS_SECTOR);
        mem.defs_write(128, &[1, 2, 3, 4]).unwrap();
        let slice = mem.defs_map(128, 4).unwrap();
        assert_eq!(slice, [1, 2, 3, 4]);
        // elsewhere in the same sector: the header words, say
        mem.defs_write(8, &[0; 4]).unwrap();
        assert!(
            std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| {
                let _ = mem.defs_write(128, &[0; 4]);
            }))
            .is_err()
        );
        assert_eq!(slice, [1, 2, 3, 4]);
        mem.reboot();
        mem.defs_erase(0).unwrap();
    }
}
