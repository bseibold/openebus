//! Password protection of the web interface and the API's write operations.
//!
//! Only a salted, iterated SHA-256 hash of the password is stored, as the
//! text `sha256i$<iterations>$<salt hex>$<hash hex>`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use base64::Engine;
use sha2::{Digest, Sha256};

/// Hash rounds: slows down guessing from a copy of the stored hash
/// (about 10 ms per check on an ESP32-C3).
pub const ITERATIONS: u32 = 1000;
/// Length limits of a password.
pub const MIN_LEN: usize = 8;
pub const MAX_LEN: usize = 64;

const PREFIX: &str = "sha256i";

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

fn digest(salt: &[u8], password: &str, iterations: u32) -> [u8; 32] {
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

/// The text to store for `password` with a random `salt`.
pub fn hash(password: &str, salt: &[u8; 16]) -> String {
    format!(
        "{PREFIX}${ITERATIONS}${}${}",
        hex(salt),
        hex(&digest(salt, password, ITERATIONS))
    )
}

/// Whether `password` matches the stored `hash` (constant time in the hash
/// comparison). An unreadable stored hash matches nothing.
pub fn verify(stored: &str, password: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some(PREFIX), Some(iterations), Some(salt), Some(expected), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    let (Ok(iterations), Some(salt), Some(expected)) =
        (iterations.parse::<u32>(), unhex(salt), unhex(expected))
    else {
        return false;
    };
    if !(1..=100_000).contains(&iterations) || expected.len() != 32 {
        return false;
    }
    let actual = digest(&salt, password, iterations);
    actual
        .iter()
        .zip(&expected)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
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

    #[test]
    fn hash_and_verify() {
        let stored = hash("correct horse", &[7; 16]);
        assert!(stored.starts_with("sha256i$1000$07070707"));
        assert!(verify(&stored, "correct horse"));
        assert!(!verify(&stored, "correct horsE"));
        assert!(!verify(&stored, ""));
        // a different salt gives a different hash
        assert_ne!(stored, hash("correct horse", &[8; 16]));
    }

    #[test]
    fn unreadable_hash_matches_nothing() {
        for stored in [
            "",
            "plain",
            "sha256i$1000$zz$00",
            "sha256i$0$00$00",
            "md5$1$00$00",
        ] {
            assert!(!verify(stored, "anything"), "{stored}");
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
