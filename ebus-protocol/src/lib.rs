//! Hardware-independent eBUS protocol primitives.
//!
//! Section references (§) point to the eBUS specification
//! "Physikalische Schicht – OSI 1, Verbindungsschicht – OSI 2", V1.3.1.
//!
//! This crate is `no_std` without allocation, so it runs on the adapter
//! firmware and on the host (for `cargo test`) alike.

#![no_std]

pub mod crc;
pub mod encode;
pub mod framer;
pub mod master;
pub mod symbols;
pub mod telegram;

pub use encode::{Request, RequestError};
pub use framer::Framer;
pub use master::{Action, ArbitrationRounds, Master, MasterConfig, SubmitError, TxError};
pub use telegram::{DecodeError, Payload, Telegram, TelegramKind, decode_frame};
