//! Hardware-independent logic of the openebus firmware.
//!
//! Everything here is `no_std` + alloc and tested on the host; the firmware
//! only adds interrupts, registers, the network stack and flash access.
//!
//! - [`driver`]: bus driver (decoding, master, requests, settings, signal)
//! - [`timing`]: arbitration timing decided in the receive interrupt
//! - [`api`]: WebSocket API message handling
//! - [`ws`]: the WebSocket session (framing, loop, limits) on the [`ws::Bus`]
//! - [`device`]: the HTTP server's platform, once for every device (on the [`hal`])
//! - [`http`]: request parsing, routing, WebSocket handshake
//! - [`ota`]: firmware update core (upload and download)
//! - [`updates`]: automatic updates from a server (settings, manifest, schedule)
//! - [`ringlog`]: ring buffer of log lines (survives restarts)
//! - [`rollback`]: trial of a new firmware, rollback decisions
//! - [`rtcmem`]: tagged entries in the memory that survives resets
//! - [`selfcheck`]: signature check of the running image
//! - [`hal`]: the traits for what the hardware provides (storage, clock, ...)
//! - [`config`]: settings: state, loading and saving
//! - [`status`]: status page and status JSON
//! - [`auth`]: password hashing and checking, login state
//! - [`ownerkeys`]: owner keys and the trusted key lists
//! - [`console`]: serial console
//! - [`image`]: partition table and app image size
//! - [`leds`]: what the status LEDs show
//! - [`replay`]: the telegram list of the `test-replay` hook
//! - [`values`]: decoded values, device bindings (standalone adapter)
//! - [`mqtt`]: MQTT settings and status (standalone adapter)
//! - `testkit` (feature `mem`): the device on the in-memory HAL, for black-box tests

#![no_std]

extern crate alloc;

pub mod api;
pub mod auth;
pub mod button;
pub mod config;
pub mod console;
pub mod defs;
pub mod device;
pub mod driver;
pub mod hal;
pub mod http;
pub mod httpclient;
pub mod image;
pub mod improv;
pub mod leds;
pub mod migrate;
pub mod mqtt;
pub mod ota;
pub mod ownerkeys;
pub mod replay;
pub mod ringlog;
pub mod rollback;
pub mod rtcmem;
pub mod secureboot;
pub mod selfcheck;
pub mod server;
pub mod session;
pub mod status;
#[cfg(feature = "mem")]
pub mod testkit;
pub mod timing;
pub mod updates;
pub mod values;
pub mod ws;

/// Log level from a name (`ESP_LOG` at build time); default `info`.
pub fn log_level(name: Option<&str>) -> log::LevelFilter {
    match name {
        Some(l) if l.eq_ignore_ascii_case("trace") => log::LevelFilter::Trace,
        Some(l) if l.eq_ignore_ascii_case("debug") => log::LevelFilter::Debug,
        Some(l) if l.eq_ignore_ascii_case("warn") => log::LevelFilter::Warn,
        Some(l) if l.eq_ignore_ascii_case("error") => log::LevelFilter::Error,
        Some(l) if l.eq_ignore_ascii_case("off") => log::LevelFilter::Off,
        _ => log::LevelFilter::Info,
    }
}

#[cfg(test)]
mod tests {
    use log::LevelFilter;

    #[test]
    fn log_levels() {
        assert_eq!(super::log_level(None), LevelFilter::Info);
        assert_eq!(super::log_level(Some("DEBUG")), LevelFilter::Debug);
        assert_eq!(super::log_level(Some("off")), LevelFilter::Off);
        assert_eq!(super::log_level(Some("nonsense")), LevelFilter::Info);
    }
}
