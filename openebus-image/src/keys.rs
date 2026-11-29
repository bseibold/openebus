//! RSA-3072 key files (PEM) and the Secure Boot V2 key material (host only).
//!
//! Keys are stored as `espsecure.py generate_signing_key --version 2 --scheme
//! rsa3072` stores them: the private key as PKCS#1 `RSA PRIVATE KEY`, the
//! public key as SPKI `PUBLIC KEY`. Reading accepts PKCS#1 and PKCS#8 private
//! keys and SPKI or PKCS#1 public keys; a private key is accepted wherever a
//! public one is asked for. Whitespace around and inside the PEM text does
//! not matter (blank lines, indentation, line breaks turned into spaces, as
//! copying a key into a form tends to do).

use core::fmt;

use rand_core::OsRng;
use rsa::BigUint;
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey, EncodeRsaPrivateKey};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePublicKey, LineEnding};
use rsa::traits::PublicKeyParts;

use crate::sector::{KEY_MATERIAL_LEN, N_LEN, key_id_of};

pub use rsa::{RsaPrivateKey, RsaPublicKey};

/// Modulus size in bits.
pub const KEY_BITS: usize = 3072;
/// The only accepted public exponent.
pub const EXPONENT: u32 = 65537;

/// A key that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    /// Not a PEM RSA key (or damaged).
    Parse,
    /// A public key where the private key is needed (signing).
    NotPrivate,
    /// Modulus is not 3072 bits.
    Size(usize),
    /// Public exponent is not 65537.
    Exponent,
    /// Key generation failed.
    Generate(String),
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyError::Parse => {
                f.write_str("not an RSA key in PEM format (PKCS#1 or PKCS#8 private, SPKI public)")
            }
            KeyError::NotPrivate => f.write_str(
                "a public key: signing needs the private key (<name>.pem, not <name>.pub.pem)",
            ),
            KeyError::Size(bits) => write!(f, "RSA modulus has {bits} bits, need {KEY_BITS}"),
            KeyError::Exponent => write!(f, "RSA public exponent must be {EXPONENT}"),
            KeyError::Generate(e) => write!(f, "key generation failed: {e}"),
        }
    }
}

impl std::error::Error for KeyError {}

/// Generates an RSA-3072 key with e = 65537 from OS randomness.
pub fn generate() -> Result<RsaPrivateKey, KeyError> {
    RsaPrivateKey::new_with_exp(&mut OsRng, KEY_BITS, &BigUint::from(EXPONENT))
        .map_err(|e| KeyError::Generate(e.to_string()))
}

/// The PEM text in its strict form: the first `-----BEGIN <label>-----`
/// line, the base64 between it and the matching `-----END <label>-----`
/// without any whitespace, rewrapped at 64 characters. `None` without both
/// markers.
fn normalize_pem(text: &str) -> Option<String> {
    let start = text.find("-----BEGIN ")?;
    let after = &text[start + "-----BEGIN ".len()..];
    let label_end = after.find("-----")?;
    let label = after[..label_end].trim();
    let body = &after[label_end + 5..];
    let end_marker = format!("-----END {label}-----");
    let body = &body[..body.find(&end_marker)?];
    let base64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in base64.as_bytes().chunks(64) {
        out.push_str(core::str::from_utf8(line).ok()?);
        out.push('\n');
    }
    out.push_str(&end_marker);
    out.push('\n');
    Some(out)
}

/// Parses a PEM private key (PKCS#1 or PKCS#8) and checks size and exponent.
pub fn parse_private_pem(text: &str) -> Result<RsaPrivateKey, KeyError> {
    let text = &normalize_pem(text).ok_or(KeyError::Parse)?;
    if text.starts_with("-----BEGIN PUBLIC KEY-----")
        || text.starts_with("-----BEGIN RSA PUBLIC KEY-----")
    {
        return Err(KeyError::NotPrivate);
    }
    let key = RsaPrivateKey::from_pkcs1_pem(text)
        .or_else(|_| RsaPrivateKey::from_pkcs8_pem(text))
        .map_err(|_| KeyError::Parse)?;
    check(&key.to_public_key())?;
    Ok(key)
}

/// Parses a PEM public key (SPKI or PKCS#1), or a private key (the public
/// half is used), and checks size and exponent.
pub fn parse_public_pem(text: &str) -> Result<RsaPublicKey, KeyError> {
    if text.contains("PRIVATE KEY") {
        return parse_private_pem(text).map(|k| k.to_public_key());
    }
    let text = &normalize_pem(text).ok_or(KeyError::Parse)?;
    let key = RsaPublicKey::from_public_key_pem(text)
        .or_else(|_| RsaPublicKey::from_pkcs1_pem(text))
        .map_err(|_| KeyError::Parse)?;
    check(&key)?;
    Ok(key)
}

/// Private key as PKCS#1 PEM (`-----BEGIN RSA PRIVATE KEY-----`).
pub fn private_pem(key: &RsaPrivateKey) -> String {
    key.to_pkcs1_pem(LineEnding::LF)
        .expect("encoding an RSA key")
        .to_string()
}

/// Public key as SPKI PEM (`-----BEGIN PUBLIC KEY-----`).
pub fn public_pem(key: &RsaPublicKey) -> String {
    key.to_public_key_pem(LineEnding::LF)
        .expect("encoding an RSA public key")
}

/// Big-endian bytes of `n` without leading zeros.
fn n_be(key: &RsaPublicKey) -> Vec<u8> {
    let bytes = key.n().to_bytes_be();
    let skip = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    bytes[skip..].to_vec()
}

fn exponent(key: &RsaPublicKey) -> Option<u32> {
    let bytes = key.e().to_bytes_be();
    let skip = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let bytes = &bytes[skip..];
    (bytes.len() <= 4).then(|| bytes.iter().fold(0, |acc, &b| acc << 8 | u32::from(b)))
}

/// Checks that the key is RSA-3072 with e = 65537.
pub fn check(key: &RsaPublicKey) -> Result<(), KeyError> {
    let n = n_be(key);
    let bits = n.len() * 8 - n.first().map_or(0, |b| b.leading_zeros() as usize);
    if bits != KEY_BITS {
        return Err(KeyError::Size(bits));
    }
    if exponent(key) != Some(EXPONENT) {
        return Err(KeyError::Exponent);
    }
    Ok(())
}

/// The 776 bytes n ‖ e ‖ rinv ‖ m' of a signature block (bytes 36..812):
/// little-endian bignums, rinv = 2^6144 mod n, m' = -n⁻¹ mod 2^32.
pub fn key_material(key: &RsaPublicKey) -> Result<[u8; KEY_MATERIAL_LEN], KeyError> {
    check(key)?;
    let mut n_le = n_be(key);
    n_le.reverse();
    let n: [u8; N_LEN] = n_le.try_into().expect("checked 3072 bits");
    let rinv = rinv(&n);
    let m = neg_inv32(u32::from_le_bytes(n[..4].try_into().unwrap()));
    let mut out = [0u8; KEY_MATERIAL_LEN];
    out[..N_LEN].copy_from_slice(&n);
    out[N_LEN..N_LEN + 4].copy_from_slice(&EXPONENT.to_le_bytes());
    out[N_LEN + 4..2 * N_LEN + 4].copy_from_slice(&rinv);
    out[2 * N_LEN + 4..].copy_from_slice(&m.to_le_bytes());
    Ok(out)
}

/// Key id of a public key: SHA-256 of [`key_material`] (the Secure Boot
/// public key digest).
pub fn key_id(key: &RsaPublicKey) -> Result<[u8; 32], KeyError> {
    Ok(key_id_of(&key_material(key)?))
}

/// -n⁻¹ mod 2^32 for odd `n0` (Newton iteration).
fn neg_inv32(n0: u32) -> u32 {
    let mut inv = n0; // correct to 3 bits for odd n0
    for _ in 0..5 {
        inv = inv.wrapping_mul(2u32.wrapping_sub(n0.wrapping_mul(inv)));
    }
    inv.wrapping_neg()
}

/// 2^(2*3072) mod n, little-endian, by repeated doubling.
fn rinv(n_le: &[u8; N_LEN]) -> [u8; N_LEN] {
    const W: usize = N_LEN / 4;
    let n: Vec<u32> = n_le
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    // x < n < 2^3072 always; one extra bit while doubling
    let mut x = [0u32; W + 1];
    x[0] = 1;
    for _ in 0..2 * KEY_BITS {
        let mut carry = 0;
        for limb in x.iter_mut() {
            let next = *limb >> 31;
            *limb = *limb << 1 | carry;
            carry = next;
        }
        let ge = x[W] != 0
            || (0..W)
                .rev()
                .find_map(|i| (x[i] != n[i]).then(|| x[i] > n[i]))
                .unwrap_or(true);
        if ge {
            let mut borrow = 0u64;
            for (i, limb) in x.iter_mut().enumerate() {
                let sub = u64::from(n.get(i).copied().unwrap_or(0)) + borrow;
                let (v, b) = u64::from(*limb).overflowing_sub(sub);
                *limb = v as u32;
                borrow = u64::from(b);
            }
        }
    }
    let mut out = [0u8; N_LEN];
    for (c, limb) in out.chunks_mut(4).zip(x) {
        c.copy_from_slice(&limb.to_le_bytes());
    }
    out
}
