//! Password protection of the web interface and the API's write operations:
//! the stored key and its checks. The login protocol (challenge, proof,
//! password change) is defined in `openebus_api::auth`; sessions are in
//! [`crate::session`].
//!
//! Stored is a key derived from the password, never the password, as the
//! text `<scheme>$<iterations>$<salt hex>$<key hex>`: `pbkdf2$10000$…` for
//! passwords set by this firmware, `sha256i$1000$…` for passwords set by the
//! first versions (they keep working until changed).

use alloc::string::String;
use alloc::vec::Vec;

use base64::Engine;
use openebus_api::auth::{self as proto, Pbkdf2, SALT_LEN, Scheme};

/// Length limits of a password (checked where the password is seen: the web
/// interface, the console, a plain password over HTTP).
pub const MIN_LEN: usize = 8;
pub const MAX_LEN: usize = 64;

/// Why a password is not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordError {
    TooShort,
    TooLong,
    /// Control characters are not allowed (they cannot be typed reliably).
    InvalidCharacter,
}

impl core::fmt::Display for PasswordError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooShort => write!(f, "password too short (at least {MIN_LEN} characters)"),
            Self::TooLong => write!(f, "password too long (at most {MAX_LEN} characters)"),
            Self::InvalidCharacter => write!(f, "password contains control characters"),
        }
    }
}

/// Checks the rules for a new password.
pub fn validate(password: &str) -> Result<(), PasswordError> {
    let len = password.chars().count();
    if len < MIN_LEN {
        return Err(PasswordError::TooShort);
    }
    if len > MAX_LEN {
        return Err(PasswordError::TooLong);
    }
    if password.chars().any(char::is_control) {
        return Err(PasswordError::InvalidCharacter);
    }
    Ok(())
}

/// The stored key of the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub scheme: Scheme,
    pub iterations: u32,
    pub salt: Vec<u8>,
    pub key: [u8; 32],
}

/// Why a new key is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// Iterations outside `MIN_ITERATIONS..=MAX_ITERATIONS`.
    Iterations,
    /// Salt not `SALT_LEN` bytes, or not hex.
    Salt,
    /// Key not 32 bytes of hex.
    Key,
    /// A password change whose MAC does not verify with the current key
    /// (wrong current password, or a stale nonce).
    Mac,
}

impl core::fmt::Display for KeyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Iterations => write!(
                f,
                "iterations must be {}..{}",
                proto::MIN_ITERATIONS,
                proto::MAX_ITERATIONS
            ),
            Self::Salt => write!(f, "salt must be {SALT_LEN} bytes of hex"),
            Self::Key => write!(f, "key must be 32 bytes of hex"),
            Self::Mac => write!(f, "the current password is wrong"),
        }
    }
}

impl Stored {
    /// Parses the stored text; `None` if unreadable (matches nothing).
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('$');
        let (Some(scheme), Some(iterations), Some(salt), Some(key), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return None;
        };
        let scheme = Scheme::from_name(scheme)?;
        let iterations: u32 = iterations.parse().ok()?;
        if !(1..=proto::MAX_ITERATIONS).contains(&iterations) {
            return None;
        }
        Some(Self {
            scheme,
            iterations,
            salt: proto::unhex(salt)?,
            key: proto::unhex_array(key)?,
        })
    }

    /// The text to store.
    pub fn to_text(&self) -> String {
        alloc::format!(
            "{}${}${}${}",
            self.scheme.name(),
            self.iterations,
            proto::hex(&self.salt),
            proto::hex(&self.key)
        )
    }

    /// A new PBKDF2 key as a client sends it (hex fields).
    pub fn from_client(iterations: u32, salt: &str, key: &str) -> Result<Self, KeyError> {
        if !(proto::MIN_ITERATIONS..=proto::MAX_ITERATIONS).contains(&iterations) {
            return Err(KeyError::Iterations);
        }
        let salt = proto::unhex(salt)
            .filter(|s| s.len() == SALT_LEN)
            .ok_or(KeyError::Salt)?;
        let key = proto::unhex_array(key).ok_or(KeyError::Key)?;
        Ok(Self {
            scheme: Scheme::Pbkdf2,
            iterations,
            salt,
            key,
        })
    }

    /// The challenge for a login against this key.
    pub fn challenge(&self, nonce: &[u8]) -> proto::Challenge {
        proto::Challenge {
            scheme: self.scheme,
            iterations: self.iterations,
            salt: proto::hex(&self.salt),
            nonce: proto::hex(nonce),
        }
    }

    /// Whether `proof` (hex) answers `nonce` (constant time).
    pub fn verify_proof(&self, nonce: &[u8], proof: &str) -> bool {
        proto::unhex(proof)
            .is_some_and(|proof| proto::equal(&proof, &proto::login_proof(&self.key, nonce)))
    }

    /// A password change sealed with this key (`openebus_api::auth`): the new
    /// key, if the MAC verifies.
    pub fn open_change(
        &self,
        nonce: &[u8],
        iterations: u32,
        salt: &str,
        sealed: &str,
        mac: &str,
    ) -> Result<Self, KeyError> {
        let sealed: [u8; 32] = proto::unhex_array(sealed).ok_or(KeyError::Key)?;
        let salt_bytes = proto::unhex(salt).ok_or(KeyError::Salt)?;
        let expected = proto::change_mac(&self.key, nonce, iterations, &salt_bytes, &sealed);
        if !proto::unhex(mac).is_some_and(|mac| proto::equal(&mac, &expected)) {
            return Err(KeyError::Mac);
        }
        let key = proto::seal_key(&self.key, nonce, &sealed);
        Self::from_client(iterations, salt, &proto::hex(&key))
    }

    /// Starts checking a plain password (HTTP Basic, console) against this
    /// key: in steps, the key derivation takes long on a device.
    pub fn check_plain(&self, password: &str) -> PlainCheck {
        let work = match self.scheme {
            Scheme::Pbkdf2 => Work::Pbkdf2(alloc::boxed::Box::new(Pbkdf2::new(
                password.as_bytes(),
                &self.salt,
                self.iterations,
            ))),
            // fast enough (the first versions' 1000 rounds)
            Scheme::Sha256i => Work::Done(proto::sha256i(&self.salt, password, self.iterations)),
        };
        PlainCheck {
            expected: self.key,
            work,
        }
    }
}

/// A new PBKDF2 key for `password` (salt from the caller's RNG), computed in
/// steps: [`PlainCheck::step`] gives the key.
pub fn derive_new(password: &str, salt: [u8; SALT_LEN], iterations: u32) -> NewKey {
    NewKey {
        salt,
        iterations,
        work: Pbkdf2::new(password.as_bytes(), &salt, iterations),
    }
}

/// A key derivation in progress for a new password.
pub struct NewKey {
    salt: [u8; SALT_LEN],
    iterations: u32,
    work: Pbkdf2,
}

impl NewKey {
    /// Runs up to `n` iterations; the stored key once done.
    pub fn step(&mut self, n: u32) -> Option<Stored> {
        self.work.step(n).map(|key| Stored {
            scheme: Scheme::Pbkdf2,
            iterations: self.iterations,
            salt: self.salt.to_vec(),
            key,
        })
    }
}

enum Work {
    Pbkdf2(alloc::boxed::Box<Pbkdf2>),
    Done([u8; 32]),
}

/// A plain password check in progress.
pub struct PlainCheck {
    expected: [u8; 32],
    work: Work,
}

impl PlainCheck {
    /// Runs up to `n` iterations; whether the password matches once done.
    pub fn step(&mut self, n: u32) -> Option<bool> {
        let key = match &mut self.work {
            Work::Pbkdf2(p) => p.step(n)?,
            Work::Done(key) => *key,
        };
        Some(proto::equal(&key, &self.expected))
    }
}

/// The password of an `Authorization: Basic` header value (the user name is
/// ignored).
pub fn basic_password(header: &str) -> Option<String> {
    let encoded = header
        .trim()
        .strip_prefix("Basic ")
        .or_else(|| header.trim().strip_prefix("basic "))?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (_, password) = text.split_once(':')?;
    Some(String::from(password))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut c: PlainCheck) -> bool {
        loop {
            if let Some(ok) = c.step(1000) {
                return ok;
            }
        }
    }

    fn new_key(password: &str) -> Stored {
        let mut k = derive_new(password, [3; SALT_LEN], 10_000);
        loop {
            if let Some(stored) = k.step(999) {
                return stored;
            }
        }
    }

    #[test]
    fn legacy_hash_still_works() {
        // stored by the first firmware for "correct horse" with salt 7×16
        // (value computed independently from the old formula)
        let text = "sha256i$1000$07070707070707070707070707070707$928a78ecb17efe3a5d603f9ab2f22f1199fe9ad7b8ab23239f4155359f23763b";
        let stored = Stored::parse(text).unwrap();
        assert_eq!(stored.to_text(), text);
        assert!(run(stored.check_plain("correct horse")));
        assert!(!run(stored.check_plain("correct horsE")));
        // a challenge for it: the client derives the same legacy key
        let nonce = [1; 16];
        let c = stored.challenge(&nonce);
        assert_eq!(c.scheme, Scheme::Sha256i);
        let key = proto::derive(
            c.scheme,
            "correct horse",
            &proto::unhex(&c.salt).unwrap(),
            c.iterations,
        );
        assert!(stored.verify_proof(&nonce, &proto::hex(&proto::login_proof(&key, &nonce))));
    }

    #[test]
    fn new_keys_and_proofs() {
        let stored = new_key("a good password");
        assert_eq!(stored.scheme, Scheme::Pbkdf2);
        assert_eq!(Stored::parse(&stored.to_text()), Some(stored.clone()));
        assert!(run(stored.check_plain("a good password")));
        assert!(!run(stored.check_plain("a bad password")));
        let nonce = [5; 16];
        let key = proto::derive(Scheme::Pbkdf2, "a good password", &stored.salt, 10_000);
        let proof = proto::hex(&proto::login_proof(&key, &nonce));
        assert!(stored.verify_proof(&nonce, &proof));
        assert!(!stored.verify_proof(&[6; 16], &proof));
        assert!(!stored.verify_proof(&nonce, "00"));
        assert!(!stored.verify_proof(&nonce, "not hex"));
    }

    #[test]
    fn password_change() {
        let stored = new_key("old password");
        let old = stored.key;
        let new = proto::derive(Scheme::Pbkdf2, "new password", &[4; 16], 20_000);
        let nonce = [8; 16];
        let sealed = proto::seal_key(&old, &nonce, &new);
        let mac = proto::change_mac(&old, &nonce, 20_000, &[4; 16], &sealed);
        let (salt, sealed, mac) = (proto::hex(&[4; 16]), proto::hex(&sealed), proto::hex(&mac));
        let changed = stored
            .open_change(&nonce, 20_000, &salt, &sealed, &mac)
            .unwrap();
        assert_eq!(changed.key, new);
        assert_eq!(changed.iterations, 20_000);
        // tampered: other iterations, other nonce
        assert_eq!(
            stored.open_change(&nonce, 30_000, &salt, &sealed, &mac),
            Err(KeyError::Mac)
        );
        assert_eq!(
            stored.open_change(&[9; 16], 20_000, &salt, &sealed, &mac),
            Err(KeyError::Mac)
        );
    }

    #[test]
    fn client_keys_are_checked() {
        let key = proto::hex(&[1; 32]);
        let salt = proto::hex(&[2; 16]);
        assert!(Stored::from_client(100_000, &salt, &key).is_ok());
        assert_eq!(
            Stored::from_client(10, &salt, &key),
            Err(KeyError::Iterations)
        );
        assert_eq!(
            Stored::from_client(100_000, "0102", &key),
            Err(KeyError::Salt)
        );
        assert_eq!(
            Stored::from_client(100_000, &salt, "0102"),
            Err(KeyError::Key)
        );
    }

    #[test]
    fn unreadable_stored_text() {
        for text in [
            "",
            "plain",
            "sha256i$1000$zz$00",
            "sha256i$0$00$00",
            "md5$1$00$00",
        ] {
            assert_eq!(Stored::parse(text), None, "{text}");
        }
    }

    #[test]
    fn rules() {
        assert_eq!(validate("short"), Err(PasswordError::TooShort));
        assert_eq!(validate("long enough"), Ok(()));
        assert_eq!(
            validate("tab\tinside"),
            Err(PasswordError::InvalidCharacter)
        );
        assert_eq!(validate(&"x".repeat(65)), Err(PasswordError::TooLong));
        // characters, not bytes
        assert_eq!(validate("ääääääää"), Ok(()));
    }

    #[test]
    fn basic_header() {
        // "admin:secret pass"
        assert_eq!(
            basic_password("Basic YWRtaW46c2VjcmV0IHBhc3M=").as_deref(),
            Some("secret pass")
        );
        // empty user name, password with a colon: ":a:b"
        assert_eq!(basic_password("Basic OmE6Yg==").as_deref(), Some("a:b"));
        assert_eq!(basic_password("Bearer xyz"), None);
        assert_eq!(basic_password("Basic !!!"), None);
    }
}
