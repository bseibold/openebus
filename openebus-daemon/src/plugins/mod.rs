//! The built-in plugins.

pub mod influxdb;
pub mod mqtt;
pub mod poll;

use anyhow::{Result, bail};

use crate::config::PluginConfig;
use crate::plugin::Plugin;

/// Names of the built-in plugins.
pub const NAMES: &[&str] = &["influxdb", "mqtt", "poll"];

/// Creates the plugin of a `[[plugin]]` entry, checking its settings.
pub fn create(config: &PluginConfig) -> Result<Box<dyn Plugin>> {
    Ok(match config.name.as_str() {
        "influxdb" => Box::new(influxdb::InfluxPlugin::new(config.parse()?)),
        "mqtt" => Box::new(mqtt::MqttPlugin::new(config.parse()?)),
        "poll" => Box::new(
            poll::PollPlugin::new(config.parse()?)
                .map_err(|e| anyhow::anyhow!("[[plugin]] {}: {e:#}", config.id()))?,
        ),
        other => bail!(
            "[[plugin]] {}: unknown plugin {other:?} (known: {})",
            config.id(),
            NAMES.join(", ")
        ),
    })
}
