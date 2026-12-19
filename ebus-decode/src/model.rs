//! The definitions as the loader builds them from TOML (feature `std`):
//! owned structs, written into a definition image (`image::write`) for
//! decoding. See [`crate::table`] for what the fields mean when decoding.

use crate::DataType;
use crate::table::{Factor, KeyType, Part, Scope};

/// A text in several languages in one string: the texts in the order of
/// [`crate::table::LANGUAGES`], separated by
/// [`crate::table::TEXT_SEPARATOR`] (see [`crate::table::Text`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Text(pub String);

impl Text {
    /// The decoding form.
    pub fn as_table(&self) -> crate::table::Text<'_> {
        crate::table::Text(&self.0)
    }
}

/// A display category of values.
#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    pub name: String,
    pub title: Text,
    pub collapsed: bool,
}

/// A device type (a device file, e.g. `wolf/cha`).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceType {
    pub name: String,
    pub title: String,
    pub description: String,
}

/// One value of a telegram.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub kind: DataType,
    pub at: u16,
    pub part: Part,
    pub factor: Factor,
    pub unit: Option<String>,
    /// Bit of type `bit`.
    pub bit: u8,
    /// Length of the variable-length types.
    pub len: u8,
    pub invalid: Option<u32>,
    /// Index into [`Library::categories`].
    pub category: Option<u16>,
    /// Labels by raw value, sorted.
    pub labels: Vec<(i32, Text)>,
    pub text: Option<Text>,
}

/// A message: a command (and optionally addresses and data prefix) with
/// fields.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub name: String,
    pub src: Option<u8>,
    pub dst: Option<u8>,
    pub pb: u8,
    pub sb: u8,
    pub prefix: Vec<Option<u8>>,
    pub len: Option<u16>,
    pub device: Option<String>,
    /// Index into [`Library::types`].
    pub device_type: Option<u16>,
    pub fields: Vec<Field>,
}

/// The fields of one register key.
#[derive(Debug, Clone, PartialEq)]
pub struct RegisterEntry {
    pub key: u16,
    pub fields: Vec<Field>,
}

/// The register entries of one scope and device name.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryGroup {
    pub scope: Scope,
    pub device: Option<String>,
    /// Sorted by key.
    pub entries: Vec<RegisterEntry>,
}

/// A family of telegrams that differ only in a key after a fixed prefix.
#[derive(Debug, Clone, PartialEq)]
pub struct RegisterSet {
    pub name: String,
    pub pb: u8,
    pub sb: u8,
    pub prefix: Vec<Option<u8>>,
    pub key: KeyType,
    pub part: Part,
    pub unknown: Option<String>,
    pub default: Field,
    /// Sorted by (scope, device).
    pub groups: Vec<EntryGroup>,
}

/// The loaded definitions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Library {
    pub types: Vec<DeviceType>,
    /// In display order.
    pub categories: Vec<Category>,
    /// Tried in order, before the register sets; the first match wins.
    pub messages: Vec<Message>,
    pub registers: Vec<RegisterSet>,
}

impl Library {
    /// Index of the device type called `name`.
    pub fn type_index(&self, name: &str) -> Option<u16> {
        self.types
            .iter()
            .position(|t| t.name == name)
            .map(|i| i as u16)
    }
}
