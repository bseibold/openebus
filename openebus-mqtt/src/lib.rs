//! MQTT for openebus, `no_std` + alloc, shared by the daemon and the
//! adapter firmware.
//!
//! - [`packet`]: encoding and decoding of the MQTT 3.1.1 packets a
//!   publishing client needs (the adapter's own client; the daemon uses
//!   rumqttc).
//! - [`ha`]: the topic layout, payloads and Home Assistant discovery
//!   messages, so both publish the same.
//! - [`keepalive`]: when the adapter's client pings, and when the broker
//!   counts as gone.

#![no_std]

extern crate alloc;

pub mod ha;
pub mod keepalive;
pub mod packet;
