//! The configuration file.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Message definitions; relative to the configuration file.
    pub definitions: PathBuf,
    pub adapter: AdapterConfig,
    #[serde(default)]
    pub api: ApiConfig,
    /// Plugins, e.g. `[[plugin]] name = "influxdb"`.
    #[serde(default, rename = "plugin")]
    pub plugins: Vec<PluginConfig>,
    /// Events queued per plugin; a plugin that falls further behind loses
    /// the oldest ones (counted as dropped).
    #[serde(default = "default_plugin_queue")]
    pub plugin_queue: usize,
}

fn default_plugin_queue() -> usize {
    10_000
}

/// A `[[plugin]]` entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginConfig {
    /// Which plugin (`influxdb`, `mqtt`).
    pub name: String,
    /// Name in the UI and logs; default: `name` (needed to run a plugin
    /// twice).
    pub id: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The plugin's own settings.
    #[serde(default)]
    pub config: toml::Table,
}

impl PluginConfig {
    pub fn id(&self) -> &str {
        self.id.as_deref().unwrap_or(&self.name)
    }

    /// The plugin's settings as its own type.
    pub fn parse<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        toml::Value::Table(self.config.clone())
            .try_into()
            .with_context(|| format!("[[plugin]] {}: config", self.id()))
    }
}

/// What an API caller may do.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Deserialize,
    serde::Serialize,
    utoipa::ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    /// Read values, telegrams and status.
    Read,
    /// Send telegrams on the bus.
    Send,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiUser {
    pub name: String,
    /// Argon2 hash (PHC string) of the password; see `openebus-daemon hash-password`.
    pub password_hash: String,
    pub permissions: Vec<Permission>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiConfig {
    /// Serve the HTTP API and web UI.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Address to listen on; `127.0.0.1` (default), or `::` for all.
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Permissions without login.
    #[serde(default = "default_anonymous")]
    pub anonymous: Vec<Permission>,
    #[serde(default, rename = "user")]
    pub users: Vec<ApiUser>,
    /// Telegrams kept in memory for the bus monitor.
    #[serde(default = "default_telegram_history")]
    pub telegram_history: usize,
}

fn default_listen() -> String {
    "127.0.0.1".into()
}

fn default_port() -> u16 {
    8090
}

fn default_anonymous() -> Vec<Permission> {
    vec![Permission::Read]
}

fn default_telegram_history() -> usize {
    500
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            listen: default_listen(),
            port: default_port(),
            anonymous: default_anonymous(),
            users: Vec::new(),
            telegram_history: default_telegram_history(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum AdapterConfig {
    /// An openebus adapter (`ws://<host>/ws`).
    Openebus { url: String },
}

fn yes() -> bool {
    true
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut config: Config =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if config.definitions.is_relative()
            && let Some(dir) = path.parent()
        {
            config.definitions = dir.join(&config.definitions);
        }
        Ok(config)
    }

    /// The enabled `[[plugin]]` entry with this id.
    pub fn plugin(&self, id: &str) -> Option<&PluginConfig> {
        self.plugins.iter().find(|p| p.enabled && p.id() == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example() {
        let config: Config =
            toml::from_str(include_str!("../openebus-daemon.example.toml")).unwrap();
        assert!(matches!(config.adapter, AdapterConfig::Openebus { .. }));
        assert_eq!(config.api.port, 8090);
        assert_eq!(config.api.anonymous, [Permission::Read]);
        let influx = config.plugin("influxdb").unwrap();
        assert_eq!(influx.config["database"].as_str(), Some("ebus"));
        assert_eq!(config.plugin_queue, 10_000);
    }

    #[test]
    fn api_users() {
        let config: ApiConfig = toml::from_str(
            r#"
listen = "::"
anonymous = []
[[user]]
name = "admin"
password_hash = "$argon2id$x"
permissions = ["read", "send"]
"#,
        )
        .unwrap();
        assert!(config.anonymous.is_empty());
        assert_eq!(
            config.users[0].permissions,
            [Permission::Read, Permission::Send]
        );
        assert!(toml::from_str::<ApiConfig>("anonymous = [\"write\"]").is_err());
    }

    #[test]
    fn openebus_adapter_and_plugins() {
        let config: Config = toml::from_str(
            r#"
definitions = "d.toml"
adapter = { kind = "openebus", url = "ws://x/ws" }

[[plugin]]
name = "mqtt"
enabled = false

[[plugin]]
name = "influxdb"
id = "second"
config = { url = "http://localhost:8086" }
"#,
        )
        .unwrap();
        assert!(matches!(config.adapter, AdapterConfig::Openebus { .. }));
        assert!(config.plugin("mqtt").is_none(), "disabled");
        assert_eq!(config.plugin("second").unwrap().name, "influxdb");
        assert!(
            toml::from_str::<Config>("definitions = \"d\"\nadapter = { kind = \"openebus\", url = \"x\" }\n[[plugin]]\nname = \"x\"\ntypo = 1").is_err()
        );
    }
}
