//! openebus-daemon: collects eBUS telegrams from an adapter, decodes them with
//! the device definitions, shows them in a web UI and API, and hands them to
//! plugins (InfluxDB, MQTT).

pub mod adapter;
pub mod bus;
pub mod client;
pub mod clock;
pub mod config;
pub mod plugin;
pub mod plugins;
pub mod util;
pub mod web;
pub mod wolf;
