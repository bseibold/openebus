//! Password login without sending the password: the shared definitions of
//! adapter, host library, CLI and web interface (which implements the same
//! in TypeScript, `firmware-ui/src/lib/auth.ts`).
//!
//! The adapter stores a key `K` derived from the password ([`Scheme`]); it
//! never needs the password itself. A login:
//!
//! 1. the client asks for a [`Challenge`]: scheme, iterations and salt of the
//!    stored key, and a one-time `nonce`;
//! 2. it derives `K` from the password ([`derive()`]) and sends
//!    [`login_proof`]`(K, nonce)`;
//! 3. the adapter compares that with its own computation.
//!
//! A passive listener sees salt, nonce and proof: no password, nothing to
//! replay. It can still test guesses offline at the cost of the key
//! derivation per guess (as with a stolen stored key).
//!
//! Changing the password sends the new key encrypted and authenticated with
//! the old one ([`seal_key`], [`change_mac`]); only setting the first
//! password (or after a button login) sends the new key unprotected.

use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Iterations for new keys (PBKDF2): the client pays them at every login,
/// the adapter only when given the plain password (HTTP Basic).
pub const DEFAULT_ITERATIONS: u32 = 10_000;
/// Accepted iterations of a new PBKDF2 key.
pub const MIN_ITERATIONS: u32 = 10_000;
pub const MAX_ITERATIONS: u32 = 1_000_000;
/// Length of salts and nonces in bytes.
pub const SALT_LEN: usize = 16;
pub const NONCE_LEN: usize = 16;

/// How a key is derived from the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    /// PBKDF2-HMAC-SHA256, 32 bytes.
    Pbkdf2,
    /// The first firmware versions' iterated SHA-256 (see [`sha256i`]);
    /// kept so stored passwords keep working until they are changed.
    Sha256i,
}

impl Scheme {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pbkdf2 => "pbkdf2",
            Self::Sha256i => "sha256i",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "pbkdf2" => Some(Self::Pbkdf2),
            "sha256i" => Some(Self::Sha256i),
            _ => None,
        }
    }
}

/// What a client needs to log in: the parameters of the stored key and a
/// one-time nonce (hex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    pub scheme: Scheme,
    pub iterations: u32,
    pub salt: String,
    pub nonce: String,
}

/// The key of `password` for `scheme`.
pub fn derive(scheme: Scheme, password: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    match scheme {
        Scheme::Pbkdf2 => {
            let mut p = Pbkdf2::new(password.as_bytes(), salt, iterations);
            loop {
                if let Some(key) = p.step(u32::MAX) {
                    return key;
                }
            }
        }
        Scheme::Sha256i => sha256i(salt, password, iterations),
    }
}

/// The legacy scheme: `h1 = SHA256(salt ‖ password)`,
/// `hᵢ = SHA256(hᵢ₋₁ ‖ salt ‖ password)`.
pub fn sha256i(salt: &[u8], password: &str, iterations: u32) -> [u8; 32] {
    let mut hash: [u8; 32] = Sha256::new()
        .chain_update(salt)
        .chain_update(password.as_bytes())
        .finalize()
        .into();
    for _ in 1..iterations {
        hash = Sha256::new()
            .chain_update(hash)
            .chain_update(salt)
            .chain_update(password.as_bytes())
            .finalize()
            .into();
    }
    hash
}

/// HMAC-SHA256 with the key's pads precomputed, for many messages (a key
/// longer than 64 bytes is hashed first, as the standard says).
#[derive(Clone)]
pub struct Hmac {
    inner: Sha256,
    outer: Sha256,
}

impl Hmac {
    pub fn new(key: &[u8]) -> Self {
        let mut block = [0u8; 64];
        if key.len() > 64 {
            block[..32].copy_from_slice(&Sha256::digest(key));
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let pad = |byte: u8| {
            let mut h = Sha256::new();
            h.update(block.map(|b| b ^ byte));
            h
        };
        Self {
            inner: pad(0x36),
            outer: pad(0x5c),
        }
    }

    /// The MAC of the concatenation of `parts`.
    pub fn mac(&self, parts: &[&[u8]]) -> [u8; 32] {
        let mut inner = self.inner.clone();
        for part in parts {
            inner.update(part);
        }
        let mut outer = self.outer.clone();
        outer.update(inner.finalize());
        outer.finalize().into()
    }
}

/// HMAC-SHA256 of the concatenation of `parts`.
pub fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    Hmac::new(key).mac(parts)
}

/// PBKDF2-HMAC-SHA256 with a 32-byte result (one block), computed in steps
/// so a device can let other work run in between.
pub struct Pbkdf2 {
    hmac: Hmac,
    u: [u8; 32],
    t: [u8; 32],
    remaining: u32,
}

impl Pbkdf2 {
    pub fn new(password: &[u8], salt: &[u8], iterations: u32) -> Self {
        let hmac = Hmac::new(password);
        let u = hmac.mac(&[salt, &1u32.to_be_bytes()]);
        Self {
            hmac,
            u,
            t: u,
            remaining: iterations.saturating_sub(1),
        }
    }

    /// Runs up to `n` iterations; the key once all are done.
    pub fn step(&mut self, n: u32) -> Option<[u8; 32]> {
        let n = n.min(self.remaining);
        for _ in 0..n {
            self.u = self.hmac.mac(&[&self.u]);
            for (t, u) in self.t.iter_mut().zip(self.u) {
                *t ^= u;
            }
        }
        self.remaining -= n;
        (self.remaining == 0).then_some(self.t)
    }
}

/// The login proof: `HMAC(K, "openebus-login" ‖ nonce)`.
pub fn login_proof(key: &[u8; 32], nonce: &[u8]) -> [u8; 32] {
    hmac(key, &[b"openebus-login", nonce])
}

/// The new key encrypted for a password change: `new ⊕ HMAC(old,
/// "openebus-key" ‖ nonce)` (the same function decrypts).
pub fn seal_key(old: &[u8; 32], nonce: &[u8], key: &[u8; 32]) -> [u8; 32] {
    let stream = hmac(old, &[b"openebus-key", nonce]);
    let mut sealed = *key;
    for (s, k) in sealed.iter_mut().zip(stream) {
        *s ^= k;
    }
    sealed
}

/// Authenticates a password change with the old key: `HMAC(old,
/// "openebus-change" ‖ nonce ‖ iterations (u32 big endian) ‖ salt ‖
/// sealed key)`.
pub fn change_mac(
    old: &[u8; 32],
    nonce: &[u8],
    iterations: u32,
    salt: &[u8],
    sealed: &[u8; 32],
) -> [u8; 32] {
    hmac(
        old,
        &[
            b"openebus-change",
            nonce,
            &iterations.to_be_bytes(),
            salt,
            sealed,
        ],
    )
}

/// Equality without an early exit (MACs and keys).
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[usize::from(b >> 4)] as char);
        s.push(DIGITS[usize::from(b & 15)] as char);
    }
    s
}

/// Bytes of a hex string (either case).
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

/// [`unhex`] of exactly `N` bytes.
pub fn unhex_array<const N: usize>(s: &str) -> Option<[u8; N]> {
    unhex(s)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> Vec<u8> {
        unhex(s).unwrap()
    }

    #[test]
    fn hmac_rfc4231() {
        // test case 2
        assert_eq!(
            hex(&hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"])),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // test case 6: a key longer than the block
        assert_eq!(
            hex(&hmac(
                &[0xaa; 131],
                &[b"Test Using Larger Than Block-Size Key - Hash Key First"]
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn pbkdf2_known_values() {
        // RFC 7914, section 11 (PBKDF2-HMAC-SHA256)
        assert_eq!(
            hex(&derive(Scheme::Pbkdf2, "passwd", b"salt", 1)),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
        assert_eq!(
            hex(&derive(Scheme::Pbkdf2, "password", b"salt", 4096)),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
    }

    #[test]
    fn pbkdf2_in_steps_is_the_same() {
        let whole = derive(Scheme::Pbkdf2, "password", b"salt", 1000);
        let mut p = Pbkdf2::new(b"password", b"salt", 1000);
        let mut out = None;
        // 143 steps of 7 cover the 999 iterations after the first
        for _ in 0..143 {
            assert!(out.is_none());
            out = p.step(7);
        }
        assert_eq!(out, Some(whole));
        assert_eq!(
            Pbkdf2::new(b"x", b"y", 1).step(0),
            Some(derive(Scheme::Pbkdf2, "x", b"y", 1))
        );
    }

    #[test]
    fn legacy_scheme() {
        // the value the first firmware stored for "correct horse", salt 7×16
        let key = sha256i(&[7; 16], "correct horse", 1000);
        assert_eq!(
            derive(Scheme::Sha256i, "correct horse", &[7; 16], 1000),
            key
        );
        assert_ne!(key, sha256i(&[7; 16], "correct horsE", 1000));
    }

    #[test]
    fn change_round_trip() {
        let old = derive(Scheme::Pbkdf2, "old password", b"s1", 10);
        let new = derive(Scheme::Pbkdf2, "new password", b"s2", 10);
        let nonce = [9u8; NONCE_LEN];
        let sealed = seal_key(&old, &nonce, &new);
        assert_ne!(sealed, new);
        assert_eq!(seal_key(&old, &nonce, &sealed), new);
        let mac = change_mac(&old, &nonce, 10, b"s2", &sealed);
        assert_ne!(mac, change_mac(&old, &nonce, 11, b"s2", &sealed));
        assert_ne!(login_proof(&old, &nonce), login_proof(&new, &nonce));
    }

    #[test]
    fn hex_and_equal() {
        assert_eq!(hex(&[0, 0xab, 0x10]), "00ab10");
        assert_eq!(h("00AB10"), [0, 0xab, 0x10]);
        assert_eq!(unhex("0"), None);
        assert_eq!(unhex("zz"), None);
        assert_eq!(unhex_array::<2>("0102"), Some([1, 2]));
        assert_eq!(unhex_array::<2>("010203"), None);
        assert!(equal(b"abc", b"abc"));
        assert!(!equal(b"abc", b"abd"));
        assert!(!equal(b"abc", b"ab"));
    }

    #[test]
    fn scheme_names() {
        for s in [Scheme::Pbkdf2, Scheme::Sha256i] {
            assert_eq!(Scheme::from_name(s.name()), Some(s));
        }
        assert_eq!(
            serde_json::to_string(&Scheme::Pbkdf2).unwrap(),
            "\"pbkdf2\""
        );
    }
}
