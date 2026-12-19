//! Data types of telegram data.
//!
//! The eBUS types (`bcd`, `data1b`, `data1c`, `data2b`, `data2c`) follow the
//! application layer specification (Spec_Prot_7 V1.6.1, §2.4) including their
//! replacement values, which mean "no value". Multi-byte integers are
//! low byte first unless the name ends in `be`.

use alloc::string::{String, ToString};

/// A decoded value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Number(f64),
    Text(String),
}

impl core::fmt::Display for Value {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Value::Number(n) => write!(f, "{n}"),
            Value::Text(t) => write!(f, "{t:?}"),
        }
    }
}

/// How to read a value from the data bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "std", derive(serde::Deserialize))]
#[cfg_attr(feature = "std", serde(rename_all = "lowercase"))]
pub enum DataType {
    U8,
    I8,
    U16,
    I16,
    U16be,
    I16be,
    U24,
    U32,
    I32,
    /// Binary coded decimal, 0..99, replacement `FF`.
    Bcd,
    /// Signed char, replacement `80`.
    Data1b,
    /// Unsigned char / 2, replacement `FF`.
    Data1c,
    /// Signed integer / 256, replacement `8000`.
    Data2b,
    /// Signed integer / 16, replacement `8000`.
    Data2c,
    /// One bit of a byte (needs `bit`), 0 or 1.
    Bit,
    /// Bytes as lowercase hex text (needs `len`).
    Hex,
    /// Bytes as text (needs `len`); trailing spaces and NULs are removed.
    Ascii,
}

impl DataType {
    /// Number of bytes read; `len` is used for the variable-length types.
    pub fn size(self, len: usize) -> usize {
        match self {
            DataType::U8
            | DataType::I8
            | DataType::Bcd
            | DataType::Data1b
            | DataType::Data1c
            | DataType::Bit => 1,
            DataType::U16
            | DataType::I16
            | DataType::U16be
            | DataType::I16be
            | DataType::Data2b
            | DataType::Data2c => 2,
            DataType::U24 => 3,
            DataType::U32 | DataType::I32 => 4,
            DataType::Hex | DataType::Ascii => len,
        }
    }

    /// All types, in the order of their codes ([`Self::code`]).
    pub const ALL: [DataType; 17] = [
        DataType::U8,
        DataType::I8,
        DataType::U16,
        DataType::I16,
        DataType::U16be,
        DataType::I16be,
        DataType::U24,
        DataType::U32,
        DataType::I32,
        DataType::Bcd,
        DataType::Data1b,
        DataType::Data1c,
        DataType::Data2b,
        DataType::Data2c,
        DataType::Bit,
        DataType::Hex,
        DataType::Ascii,
    ];

    /// The type's number in definition images (`image`).
    pub fn code(self) -> u8 {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0) as u8
    }

    /// The type of [`Self::code`].
    pub fn from_code(code: u8) -> Option<DataType> {
        Self::ALL.get(usize::from(code)).copied()
    }

    /// Whether the type produces a number.
    pub fn is_numeric(self) -> bool {
        !matches!(self, DataType::Hex | DataType::Ascii)
    }

    /// The raw integer of `bytes` (exactly [`Self::size`] bytes), before any
    /// scaling; `None` for text types.
    pub fn raw(self, bytes: &[u8]) -> Option<u32> {
        let le = |b: &[u8]| b.iter().rev().fold(0u32, |acc, &x| acc << 8 | x as u32);
        let be = |b: &[u8]| b.iter().fold(0u32, |acc, &x| acc << 8 | x as u32);
        match self {
            DataType::Hex | DataType::Ascii => None,
            DataType::U16be | DataType::I16be => Some(be(bytes)),
            _ => Some(le(bytes)),
        }
    }

    /// Decodes `bytes` (exactly [`Self::size`] bytes). `None` for the
    /// replacement value of the eBUS types and for invalid BCD digits.
    pub fn decode(self, bytes: &[u8], bit: u8) -> Option<Value> {
        let raw = self.raw(bytes);
        let n = |x: f64| Some(Value::Number(x));
        match self {
            DataType::U8 | DataType::U16 | DataType::U16be | DataType::U24 | DataType::U32 => {
                n(raw? as f64)
            }
            DataType::I8 => n(raw? as u8 as i8 as f64),
            DataType::I16 | DataType::I16be => n(raw? as u16 as i16 as f64),
            DataType::I32 => n(raw? as i32 as f64),
            DataType::Bcd => {
                let b = bytes[0];
                let (hi, lo) = (b >> 4, b & 0x0f);
                if hi > 9 || lo > 9 {
                    return None;
                }
                n((hi * 10 + lo) as f64)
            }
            DataType::Data1b => match bytes[0] {
                0x80 => None,
                b => n(b as i8 as f64),
            },
            DataType::Data1c => match bytes[0] {
                0xff => None,
                b => n(b as f64 / 2.0),
            },
            DataType::Data2b | DataType::Data2c => match raw? as u16 {
                0x8000 => None,
                x => {
                    let div = if self == DataType::Data2b {
                        256.0
                    } else {
                        16.0
                    };
                    n(x as i16 as f64 / div)
                }
            },
            DataType::Bit => n(((bytes[0] >> bit) & 1) as f64),
            DataType::Hex => Some(Value::Text(
                bytes.iter().map(|b| alloc::format!("{b:02x}")).collect(),
            )),
            DataType::Ascii => {
                let text: String = bytes.iter().map(|&b| b as char).collect();
                Some(Value::Text(text.trim_end_matches([' ', '\0']).to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(t: DataType, bytes: &[u8]) -> Option<f64> {
        match t.decode(bytes, 0)? {
            Value::Number(n) => Some(n),
            Value::Text(_) => panic!("text"),
        }
    }

    /// Examples from the specification's table (§2.4.2.1).
    #[test]
    fn spec_examples() {
        assert_eq!(num(DataType::Bcd, &[0x12]), Some(12.0));
        assert_eq!(num(DataType::Bcd, &[0xff]), None);
        assert_eq!(num(DataType::Bcd, &[0x1a]), None);

        assert_eq!(num(DataType::Data1b, &[0x7f]), Some(127.0));
        assert_eq!(num(DataType::Data1b, &[0x81]), Some(-127.0));
        assert_eq!(num(DataType::Data1b, &[0x80]), None);

        assert_eq!(num(DataType::Data1c, &[0x64]), Some(50.0));
        assert_eq!(num(DataType::Data1c, &[0xc8]), Some(100.0));
        assert_eq!(num(DataType::Data1c, &[0xff]), None);

        // low byte first
        assert_eq!(num(DataType::Data2b, &[0x01, 0x00]), Some(1.0 / 256.0));
        assert_eq!(num(DataType::Data2b, &[0xff, 0xff]), Some(-1.0 / 256.0));
        assert_eq!(num(DataType::Data2b, &[0x00, 0xff]), Some(-1.0));
        assert_eq!(num(DataType::Data2b, &[0x00, 0x80]), None);

        assert_eq!(num(DataType::Data2c, &[0x01, 0x00]), Some(1.0 / 16.0));
        assert_eq!(num(DataType::Data2c, &[0xf0, 0xff]), Some(-1.0));
        assert_eq!(num(DataType::Data2c, &[0xff, 0x7f]), Some(32767.0 / 16.0));
        assert_eq!(num(DataType::Data2c, &[0x00, 0x80]), None);
    }

    #[test]
    fn integers() {
        assert_eq!(num(DataType::U16, &[0x34, 0x12]), Some(0x1234 as f64));
        assert_eq!(num(DataType::U16be, &[0x12, 0x34]), Some(0x1234 as f64));
        assert_eq!(num(DataType::I16, &[0x9c, 0xff]), Some(-100.0));
        assert_eq!(num(DataType::I16be, &[0xff, 0x9c]), Some(-100.0));
        assert_eq!(num(DataType::I8, &[0xfe]), Some(-2.0));
        assert_eq!(num(DataType::U24, &[1, 2, 3]), Some(0x030201 as f64));
        assert_eq!(num(DataType::I32, &[0xff; 4]), Some(-1.0));
        assert_eq!(num(DataType::U32, &[0xff; 4]), Some(u32::MAX as f64));
        assert_eq!(DataType::Bit.decode(&[0b0100], 2), Some(Value::Number(1.0)));
        assert_eq!(DataType::Bit.decode(&[0b0100], 1), Some(Value::Number(0.0)));
    }

    #[test]
    fn text() {
        assert_eq!(
            DataType::Hex.decode(&[0xab, 0x01], 0),
            Some(Value::Text("ab01".into()))
        );
        assert_eq!(
            DataType::Ascii.decode(b"BAI\0 ", 0),
            Some(Value::Text("BAI".into()))
        );
    }
}
