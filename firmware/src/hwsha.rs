//! PBKDF2-HMAC-SHA256 on the SHA accelerator, for checking plain passwords
//! (HTTP Basic, the console) against the stored key: the software SHA-256
//! takes 67 µs per iteration on the ESP32-C3, the accelerator 17 µs.
//!
//! HMAC needs the hash state after the key block twice per iteration. Every
//! PBKDF2 message after the first is the 32-byte previous result, so each
//! hash is exactly one block of fixed layout: [`pbkdf2`] writes the saved
//! pad state (8 words) and the block (16 words) into the registers, starts
//! the engine and reads the 8 result words, nothing else. ([`pbkdf2_digest`]
//! does the same with esp-hal's `ShaDigest` save and restore, which copies
//! the whole context per message: for the benchmark.) Nothing else uses the
//! accelerator (WiFi brings its own software SHA, TLS and the image check
//! use the `sha2` crate). Same result as `openebus_api::auth::Pbkdf2`
//! (checked by [`bench`]).

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use esp_hal::peripherals::SHA;
use esp_hal::sha::{Context, Sha, Sha256, ShaDigest};
use sha2::Digest;

/// The accelerator, once [`init`] gave it.
static SHA_ENGINE: Mutex<CriticalSectionRawMutex, Option<Sha<'static>>> = Mutex::new(None);

/// Iterations between yields (a few milliseconds).
const ITERATIONS_PER_STEP: u32 = 1000;

/// Takes the accelerator, if it computes the same as the software (a
/// short PBKDF2 at boot; e.g. on a chip whose registers differ, plain
/// passwords then use the software, slower but right).
pub async fn init(sha: SHA<'static>) {
    *SHA_ENGINE.lock().await = Some(Sha::new(sha));
    let (password, salt) = (b"self-test".as_slice(), [0x5a; 16]);
    let soft =
        openebus_api::auth::derive(openebus_api::auth::Scheme::Pbkdf2, "self-test", &salt, 3);
    if pbkdf2(password, &salt, 3).await != Some(soft) {
        log::warn!("SHA accelerator: self-test failed, plain passwords use the software SHA-256");
        *SHA_ENGINE.lock().await = None;
    }
}

fn update(digest: &mut ShaDigest<'static, Sha256, &mut Sha<'static>>, mut data: &[u8]) {
    while !data.is_empty() {
        match digest.update(data) {
            Ok(rest) => data = rest,
            Err(nb::Error::WouldBlock) => {}
        }
    }
}

fn finish(digest: &mut ShaDigest<'static, Sha256, &mut Sha<'static>>) -> [u8; 32] {
    let mut out = [0u8; 32];
    while let Err(nb::Error::WouldBlock) = digest.finish(&mut out) {}
    out
}

/// HMAC-SHA256 with saved pad states.
struct Hmac {
    inner: Context<Sha256>,
    outer: Context<Sha256>,
}

impl Hmac {
    fn new(sha: &mut Sha<'static>, key: &[u8]) -> Self {
        let mut block = [0u8; 64];
        if key.len() > 64 {
            block[..32].copy_from_slice(&sha2::Sha256::digest(key));
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let mut pad = |byte: u8| {
            let mut ctx = Context::new();
            let mut digest = ShaDigest::<Sha256, _>::new(&mut *sha);
            update(&mut digest, &block.map(|b| b ^ byte));
            while let Err(nb::Error::WouldBlock) = digest.save(&mut ctx) {}
            ctx
        };
        Self {
            inner: pad(0x36),
            outer: pad(0x5c),
        }
    }

    fn mac(&mut self, sha: &mut Sha<'static>, parts: &[&[u8]]) -> [u8; 32] {
        let mut digest = ShaDigest::restore(&mut *sha, &mut self.inner);
        for part in parts {
            update(&mut digest, part);
        }
        let inner = finish(&mut digest);
        let mut digest = ShaDigest::restore(&mut *sha, &mut self.outer);
        update(&mut digest, &inner);
        finish(&mut digest)
    }
}

/// One SHA-256 block on the engine: continued from state `h` (`None`: the
/// initial value), returns the new state. Words in the engine's byte order
/// (native: `u32::from_ne_bytes` of the message bytes). Writes only
/// `block[..words]`: the engine keeps its message registers, so a tail that
/// stays the same is written once.
fn block(h: Option<&[u32; 8]>, block: &[u32; 16], words: usize) -> [u32; 8] {
    let regs = SHA::regs();
    for (i, word) in block[..words].iter().enumerate() {
        regs.m_mem(i).write(|w| unsafe { w.bits(*word) });
    }
    match h {
        Some(h) => {
            for (i, word) in h.iter().enumerate() {
                regs.h_mem(i).write(|w| unsafe { w.bits(*word) });
            }
            regs.continue_().write(|w| w.continue_().set_bit());
        }
        None => {
            regs.start().write(|w| w.start().set_bit());
        }
    }
    while regs.busy().read().state().bit_is_set() {}
    core::array::from_fn(|i| regs.h_mem(i).read().bits())
}

fn words<const N: usize>(bytes: &[u8]) -> [u32; N] {
    core::array::from_fn(|i| u32::from_ne_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()))
}

fn bytes(words: &[u32; 8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (chunk, word) in out.chunks_mut(4).zip(words) {
        chunk.copy_from_slice(&word.to_ne_bytes());
    }
    out
}

/// The second block of an HMAC hash of a 32-byte message (after the 64-byte
/// pad block): message, `0x80`, zeros, the bit length 96 × 8 (big endian).
fn padded(message: &[u32; 8]) -> [u32; 16] {
    let mut tail = [0u8; 32];
    tail[0] = 0x80;
    tail[30..].copy_from_slice(&(96u16 * 8).to_be_bytes());
    let tail: [u32; 8] = words(&tail);
    core::array::from_fn(|i| if i < 8 { message[i] } else { tail[i - 8] })
}

/// PBKDF2-HMAC-SHA256 (32 bytes) of `password`, on the accelerator by its
/// registers; yields to other tasks every [`ITERATIONS_PER_STEP`]. `None`
/// if [`init`] was not called.
pub async fn pbkdf2(password: &[u8], salt: &[u8], iterations: u32) -> Option<[u8; 32]> {
    // the first message (salt ‖ 1) has any length: in software, once
    let first = openebus_api::auth::hmac(password, &[salt, &1u32.to_be_bytes()]);
    let mut key = [0u8; 64];
    if password.len() > 64 {
        key[..32].copy_from_slice(&sha2::Sha256::digest(password));
    } else {
        key[..password.len()].copy_from_slice(password);
    }
    let (inner, outer) = {
        let mut engine = SHA_ENGINE.lock().await;
        let sha = engine.as_mut()?;
        // sets the SHA-256 mode
        let _mode = ShaDigest::<Sha256, _>::new(&mut *sha).cancel();
        (
            block(None, &words(&key.map(|b| b ^ 0x36)), 16),
            block(None, &words(&key.map(|b| b ^ 0x5c)), 16),
        )
    };
    let mut u: [u32; 8] = words(&first);
    let mut t = u;
    let mut remaining = iterations.max(1) - 1;
    while remaining > 0 {
        let n = remaining.min(ITERATIONS_PER_STEP);
        {
            let mut engine = SHA_ENGINE.lock().await;
            let sha = engine.as_mut()?;
            let _mode = ShaDigest::<Sha256, _>::new(&mut *sha).cancel();
            // the padding and length half is the same for every message
            let regs = SHA::regs();
            for (i, word) in padded(&u).iter().enumerate().skip(8) {
                regs.m_mem(i).write(|w| unsafe { w.bits(*word) });
            }
            for _ in 0..n {
                let h = block(Some(&inner), &padded(&u), 8);
                u = block(Some(&outer), &padded(&h), 8);
                for (t, u) in t.iter_mut().zip(u) {
                    *t ^= u;
                }
            }
        }
        remaining -= n;
        embassy_futures::yield_now().await;
    }
    Some(bytes(&t))
}

/// [`pbkdf2`] with esp-hal's `ShaDigest` save and restore (slower: for the
/// benchmark).
pub async fn pbkdf2_digest(password: &[u8], salt: &[u8], iterations: u32) -> Option<[u8; 32]> {
    let mut remaining = iterations.max(1);
    let (mut hmac, mut u) = {
        let mut engine = SHA_ENGINE.lock().await;
        let sha = engine.as_mut()?;
        let mut hmac = Hmac::new(sha, password);
        let u = hmac.mac(sha, &[salt, &1u32.to_be_bytes()]);
        (hmac, u)
    };
    let mut t = u;
    remaining -= 1;
    while remaining > 0 {
        let n = remaining.min(ITERATIONS_PER_STEP);
        {
            let mut engine = SHA_ENGINE.lock().await;
            let sha = engine.as_mut()?;
            for _ in 0..n {
                u = hmac.mac(sha, &[&u]);
                for (t, u) in t.iter_mut().zip(u) {
                    *t ^= u;
                }
            }
        }
        remaining -= n;
        embassy_futures::yield_now().await;
    }
    Some(t)
}

/// Compares the accelerator with the software PBKDF2 and logs the times
/// (feature `bench-pbkdf2`).
#[cfg(feature = "bench-pbkdf2")]
pub async fn bench() {
    use embassy_time::Instant;
    use log::{info, warn};
    use openebus_api::auth::Pbkdf2;

    let (password, salt) = (b"a bench password".as_slice(), [7u8; 16]);
    for iterations in [1, 2, 1000, 10_000] {
        let start = Instant::now();
        let mut soft = Pbkdf2::new(password, &salt, iterations);
        let soft_key = soft.step(u32::MAX).unwrap_or_default();
        let soft_us = start.elapsed().as_micros();
        let start = Instant::now();
        let digest_key = pbkdf2_digest(password, &salt, iterations)
            .await
            .unwrap_or_default();
        let digest_us = start.elapsed().as_micros();
        let start = Instant::now();
        let hard_key = pbkdf2(password, &salt, iterations)
            .await
            .unwrap_or_default();
        let hard_us = start.elapsed().as_micros();
        let same = soft_key == hard_key && soft_key == digest_key;
        let it = u64::from(iterations);
        let line = alloc::format!(
            "bench PBKDF2 {iterations} iterations: software {soft_us} us ({} us/it), esp-hal digest {digest_us} us ({} us/it), registers {hard_us} us ({} us/it), {}",
            soft_us / it,
            digest_us / it,
            hard_us / it,
            if same { "same key" } else { "DIFFERENT KEY" }
        );
        if same {
            info!("{line}")
        } else {
            warn!("{line}")
        }
    }
    for iterations in [100_000, 300_000] {
        let start = Instant::now();
        let _ = pbkdf2(password, &salt, iterations).await;
        info!(
            "bench PBKDF2 {iterations} iterations: hardware {} ms (with yields)",
            start.elapsed().as_millis()
        );
    }
}
