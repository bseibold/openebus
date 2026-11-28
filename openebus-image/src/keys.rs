//! Key files: one key per file as 64 hex digits (`.pub` public key, `.key`
//! 32-byte secret seed).

use core::fmt;

/// A key file that is not 64 hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyError;

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("key file must hold 64 hex digits")
    }
}

impl std::error::Error for KeyError {}

/// Parses a key file; surrounding whitespace is ignored.
pub fn parse(text: &str) -> Result<[u8; 32], KeyError> {
    let t = text.trim().as_bytes();
    if t.len() != 64 {
        return Err(KeyError);
    }
    let nibble = |c: u8| (c as char).to_digit(16).map(|d| d as u8).ok_or(KeyError);
    let mut key = [0; 32];
    for (b, pair) in key.iter_mut().zip(t.chunks(2)) {
        *b = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Ok(key)
}

/// Formats a key as the content of a key file (hex and a newline).
pub fn format(key: &[u8; 32]) -> String {
    let mut s: String = key.iter().map(|b| format!("{b:02x}")).collect();
    s.push('\n');
    s
}

/// Generates a key pair from OS randomness: `(secret seed, public key)`.
pub fn generate() -> ([u8; 32], [u8; 32]) {
    let pair = ed25519_compact::KeyPair::generate();
    (*pair.sk.seed(), *pair.pk)
}

/// Public key belonging to a secret seed.
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    *ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new(*seed)).pk
}
