//! Owner keys: signing keys the owner of an adapter adds to the keys the
//! firmware trusts, so the owner's own builds install like official ones
//! (over WiFi, by a server) without skipping the signature check. Stored in
//! the settings (NVS), so a factory reset or USB flashing removes them;
//! nothing is burned into the chip.
//!
//! A key is given by its key id (`openebus image key-id <key.pem>`, the
//! SHA-256 of its Secure Boot V2 key material) and a name. There are
//! [`SLOTS`] fixed slots behind the compiled-in keys: the signature status
//! refers to keys by index, so removing one must not move the others.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

/// Number of owner key slots.
pub const SLOTS: usize = 3;
/// Longest name, in bytes.
pub const NAME_MAX: usize = 24;

/// One owner key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerKey {
    pub id: [u8; 32],
    pub name: String,
}

/// Why a key cannot be added or removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerKeyError {
    /// Not 64 hex digits.
    BadId,
    /// Empty, too long, or not printable ASCII.
    BadName,
    /// The firmware or an owner slot trusts it already.
    AlreadyTrusted,
    /// All slots are used.
    Full,
    /// No key in that slot.
    NoSuchSlot,
}

impl OwnerKeyError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::BadId => "key id must be 64 hex digits (openebus image key-id <key.pem>)",
            Self::BadName => "name must be 1 to 24 printable characters",
            Self::AlreadyTrusted => "this key is trusted already",
            Self::Full => "all owner key slots are used: remove one first",
            Self::NoSuchSlot => "no owner key in that slot",
        }
    }
}

/// Parses a key id: 64 hex digits.
pub fn parse_id(text: &str) -> Result<[u8; 32], OwnerKeyError> {
    openebus_api::auth::unhex_array(text.trim()).ok_or(OwnerKeyError::BadId)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name.bytes().all(|b| (0x20..0x7f).contains(&b))
        && name.trim() == name
}

/// The owner key slots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerKeys {
    slots: [Option<OwnerKey>; SLOTS],
}

impl OwnerKeys {
    pub const fn new() -> Self {
        Self {
            slots: [None, None, None],
        }
    }

    /// Reads the stored text: one line per used slot, `<slot> <id hex>
    /// <name>`. Unreadable lines are skipped.
    pub fn parse(text: &str) -> Self {
        let mut keys = Self::new();
        for line in text.lines() {
            let mut parts = line.splitn(3, ' ');
            let (Some(slot), Some(id), Some(name)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let (Ok(slot), Ok(id)) = (slot.parse::<usize>(), parse_id(id)) else {
                continue;
            };
            if slot < SLOTS && valid_name(name) {
                keys.slots[slot] = Some(OwnerKey {
                    id,
                    name: String::from(name),
                });
            }
        }
        keys
    }

    /// The text [`Self::parse`] reads.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for (slot, key) in self.slots.iter().enumerate() {
            if let Some(k) = key {
                let _ = writeln!(s, "{slot} {} {}", openebus_api::auth::hex(&k.id), k.name);
            }
        }
        s
    }

    /// Checks whether `id` could be added (without adding it): the slot it
    /// would get.
    pub fn check_add(
        &self,
        id: &[u8; 32],
        name: &str,
        compiled: &[[u8; 32]],
    ) -> Result<usize, OwnerKeyError> {
        if !valid_name(name) {
            return Err(OwnerKeyError::BadName);
        }
        if compiled.contains(id) || self.slots.iter().flatten().any(|k| k.id == *id) {
            return Err(OwnerKeyError::AlreadyTrusted);
        }
        self.slots
            .iter()
            .position(Option::is_none)
            .ok_or(OwnerKeyError::Full)
    }

    /// Adds a key in the first free slot; returns the slot.
    pub fn add(
        &mut self,
        id: [u8; 32],
        name: &str,
        compiled: &[[u8; 32]],
    ) -> Result<usize, OwnerKeyError> {
        let slot = self.check_add(&id, name, compiled)?;
        self.slots[slot] = Some(OwnerKey {
            id,
            name: String::from(name),
        });
        Ok(slot)
    }

    /// Empties a slot.
    pub fn remove(&mut self, slot: usize) -> Result<OwnerKey, OwnerKeyError> {
        self.slots
            .get_mut(slot)
            .and_then(Option::take)
            .ok_or(OwnerKeyError::NoSuchSlot)
    }

    /// The used slots.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &OwnerKey)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, k)| k.as_ref().map(|k| (i, k)))
    }

    /// The trusted key ids: `compiled`, then one per slot (all zeros for an
    /// empty one, which no signature block has).
    pub fn trusted(&self, compiled: &[[u8; 32]]) -> Vec<[u8; 32]> {
        let mut ids = compiled.to_vec();
        ids.extend(
            self.slots
                .iter()
                .map(|k| k.as_ref().map_or([0; 32], |k| k.id)),
        );
        ids
    }

    /// Names in the order of [`Self::trusted`]: `owner: <name>` for an owner
    /// key, empty for an empty slot.
    pub fn trusted_names(&self, compiled: &[&str]) -> Vec<String> {
        let mut names: Vec<String> = compiled.iter().map(|n| String::from(*n)).collect();
        names.extend(self.slots.iter().map(|k| {
            k.as_ref()
                .map_or_else(String::new, |k| alloc::format!("owner: {}", k.name))
        }));
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: [u8; 32] = [0xaa; 32];
    const B: [u8; 32] = [0xbb; 32];
    const C: [u8; 32] = [0xcc; 32];
    const D: [u8; 32] = [0xdd; 32];
    const COMPILED: [[u8; 32]; 1] = [[0x11; 32]];

    #[test]
    fn add_remove_and_fixed_slots() {
        let mut k = OwnerKeys::new();
        assert_eq!(k.add(A, "laptop", &COMPILED), Ok(0));
        assert_eq!(k.add(B, "ci", &COMPILED), Ok(1));
        assert_eq!(k.add(C, "spare", &COMPILED), Ok(2));
        assert_eq!(k.add(D, "more", &COMPILED), Err(OwnerKeyError::Full));
        // removing slot 0 keeps the others where they are
        assert_eq!(k.remove(0).map(|k| k.name), Ok(String::from("laptop")));
        assert_eq!(k.remove(0), Err(OwnerKeyError::NoSuchSlot));
        let ids = k.trusted(&COMPILED);
        assert_eq!(ids, [[0x11; 32], [0; 32], B, C]);
        assert_eq!(
            k.trusted_names(&["release"]),
            ["release", "", "owner: ci", "owner: spare"]
        );
        // the free slot is used again
        assert_eq!(k.add(D, "new", &COMPILED), Ok(0));
        assert_eq!(k.remove(7), Err(OwnerKeyError::NoSuchSlot));
    }

    #[test]
    fn refuses_duplicates_and_bad_input() {
        let mut k = OwnerKeys::new();
        assert_eq!(
            k.add(COMPILED[0], "x", &COMPILED),
            Err(OwnerKeyError::AlreadyTrusted)
        );
        k.add(A, "a", &COMPILED).unwrap();
        assert_eq!(k.add(A, "b", &COMPILED), Err(OwnerKeyError::AlreadyTrusted));
        for name in ["", " pad", "x\ny", "ä", &"n".repeat(NAME_MAX + 1)] {
            assert_eq!(
                k.add(B, name, &COMPILED),
                Err(OwnerKeyError::BadName),
                "{name:?}"
            );
        }
        assert!(k.add(B, &"n".repeat(NAME_MAX), &COMPILED).is_ok());
        assert_eq!(parse_id("12"), Err(OwnerKeyError::BadId));
        assert_eq!(parse_id(&"ab".repeat(32)), Ok([0xab; 32]));
    }

    #[test]
    fn text_round_trip() {
        let mut k = OwnerKeys::new();
        k.add(A, "my laptop", &COMPILED).unwrap();
        k.add(B, "ci", &COMPILED).unwrap();
        k.remove(0).unwrap();
        let text = k.to_text();
        assert_eq!(text, alloc::format!("1 {} ci\n", "bb".repeat(32)));
        assert_eq!(OwnerKeys::parse(&text), k);
        // garbage lines are skipped
        let mixed = alloc::format!("{text}junk\n9 {} far\n0 zz name\n", "cc".repeat(32));
        assert_eq!(OwnerKeys::parse(&mixed), k);
    }
}
