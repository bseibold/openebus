//! MQTT client settings and status of the standalone adapter. Hardware
//! independent; the client task and the storage are in the firmware.

use alloc::format;
use alloc::string::{String, ToString};

use serde::{Deserialize, Serialize};

/// Longest host name.
pub const MAX_HOST_LEN: usize = 64;
/// Longest user name and password.
pub const MAX_CREDENTIAL_LEN: usize = 64;
/// Longest topic (base topic, discovery prefix).
pub const MAX_TOPIC_LEN: usize = 64;
/// Longest client id (MQTT 3.1 limit).
pub const MAX_CLIENT_ID_LEN: usize = 23;

/// Settings of the MQTT client, saved as JSON (password included).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MqttSettings {
    /// Publish to the broker.
    pub enabled: bool,
    /// Broker host name or IPv4 address.
    pub host: String,
    /// Broker port.
    pub port: u16,
    /// User name (empty: none).
    pub username: String,
    /// Password (empty: none).
    pub password: String,
    /// Topic prefix of all published values.
    pub base_topic: String,
    /// Publish Home Assistant discovery messages.
    pub discovery: bool,
    /// Home Assistant discovery topic prefix.
    pub discovery_prefix: String,
    /// Client id (empty: derived from the MAC, see [`client_id`]).
    pub client_id: String,
}

impl Default for MqttSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 1883,
            username: String::new(),
            password: String::new(),
            base_topic: "ebus".to_string(),
            discovery: true,
            discovery_prefix: "homeassistant".to_string(),
            client_id: String::new(),
        }
    }
}

/// A change from `POST /api/mqtt`: absent fields stay. `password: ""`
/// removes the password; the password is never returned.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttSettingsUpdate {
    /// New [`MqttSettings::enabled`].
    pub enabled: Option<bool>,
    /// New [`MqttSettings::host`].
    pub host: Option<String>,
    /// New [`MqttSettings::port`].
    pub port: Option<u16>,
    /// New [`MqttSettings::username`].
    pub username: Option<String>,
    /// New [`MqttSettings::password`].
    pub password: Option<String>,
    /// New [`MqttSettings::base_topic`].
    pub base_topic: Option<String>,
    /// New [`MqttSettings::discovery`].
    pub discovery: Option<bool>,
    /// New [`MqttSettings::discovery_prefix`].
    pub discovery_prefix: Option<String>,
    /// New [`MqttSettings::client_id`].
    pub client_id: Option<String>,
}

/// Why settings are refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MqttSettingsError {
    /// Enabled without a broker host.
    NoHost,
    /// Host is too long or has characters other than letters, digits, `.`, `-`.
    Host,
    /// Port is 0.
    Port,
    /// Not a valid topic prefix; the field name (`base_topic` or `discovery_prefix`).
    Topic(&'static str),
    /// Not empty or 1 to 23 characters of `A-Za-z0-9_-`.
    ClientId,
    /// Field is longer than allowed; the field name.
    TooLong(&'static str),
}

impl MqttSettingsError {
    /// Short English description for the API.
    pub fn message(&self) -> String {
        match self {
            Self::NoHost => "enabling MQTT needs a broker host".to_string(),
            Self::Host => {
                "host must be at most 64 characters of letters, digits, . and -".to_string()
            }
            Self::Port => "port must be 1 to 65535".to_string(),
            Self::Topic(f) => format!(
                "{f} must be 1 to 64 characters, without + # or empty levels, and not start or end with /"
            ),
            Self::ClientId => {
                "client_id must be empty or 1 to 23 characters of letters, digits, _ and -"
                    .to_string()
            }
            Self::TooLong(f) => format!("{f} must be at most 64 bytes"),
        }
    }
}

impl core::fmt::Display for MqttSettingsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.message())
    }
}

fn valid_topic(t: &str) -> bool {
    (1..=MAX_TOPIC_LEN).contains(&t.len())
        && !t.contains(['+', '#', '\0'])
        && t.split('/').all(|level| !level.is_empty())
}

impl MqttSettings {
    /// The settings with `update` applied, validated.
    pub fn apply(&self, update: &MqttSettingsUpdate) -> Result<Self, MqttSettingsError> {
        let mut s = self.clone();
        if let Some(v) = update.enabled {
            s.enabled = v;
        }
        if let Some(v) = &update.host {
            s.host = v.clone();
        }
        if let Some(v) = update.port {
            s.port = v;
        }
        if let Some(v) = &update.username {
            s.username = v.clone();
        }
        if let Some(v) = &update.password {
            s.password = v.clone();
        }
        if let Some(v) = &update.base_topic {
            s.base_topic = v.clone();
        }
        if let Some(v) = update.discovery {
            s.discovery = v;
        }
        if let Some(v) = &update.discovery_prefix {
            s.discovery_prefix = v.clone();
        }
        if let Some(v) = &update.client_id {
            s.client_id = v.clone();
        }
        s.validate()?;
        Ok(s)
    }

    /// Validation of complete settings (also for settings loaded from storage).
    pub fn validate(&self) -> Result<(), MqttSettingsError> {
        if self.host.len() > MAX_HOST_LEN
            || !self
                .host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return Err(MqttSettingsError::Host);
        }
        if self.enabled && self.host.is_empty() {
            return Err(MqttSettingsError::NoHost);
        }
        if self.port == 0 {
            return Err(MqttSettingsError::Port);
        }
        if !valid_topic(&self.base_topic) {
            return Err(MqttSettingsError::Topic("base_topic"));
        }
        if !valid_topic(&self.discovery_prefix) {
            return Err(MqttSettingsError::Topic("discovery_prefix"));
        }
        let id = &self.client_id;
        if !id.is_empty()
            && (id.len() > MAX_CLIENT_ID_LEN
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        {
            return Err(MqttSettingsError::ClientId);
        }
        if self.username.len() > MAX_CREDENTIAL_LEN {
            return Err(MqttSettingsError::TooLong("username"));
        }
        if self.password.len() > MAX_CREDENTIAL_LEN {
            return Err(MqttSettingsError::TooLong("password"));
        }
        Ok(())
    }
}

/// Connection state for the status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MqttState {
    /// Not enabled.
    Off,
    /// Connecting to the broker.
    Connecting,
    /// Connected.
    Connected,
    /// Connection failed, retrying later.
    Error,
}

/// `GET /api/mqtt`: the settings without the password, and the state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MqttStatus {
    /// See [`MqttSettings::enabled`].
    pub enabled: bool,
    /// See [`MqttSettings::host`].
    pub host: String,
    /// See [`MqttSettings::port`].
    pub port: u16,
    /// See [`MqttSettings::username`].
    pub username: String,
    /// A password is set (the password itself is never returned).
    pub password_set: bool,
    /// See [`MqttSettings::base_topic`].
    pub base_topic: String,
    /// See [`MqttSettings::discovery`].
    pub discovery: bool,
    /// See [`MqttSettings::discovery_prefix`].
    pub discovery_prefix: String,
    /// See [`MqttSettings::client_id`].
    pub client_id: String,
    /// Connection state.
    pub state: MqttState,
    /// The last connection error, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Messages published since start.
    pub published: u32,
    /// Seconds connected (None if not connected).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected_s: Option<u32>,
}

impl MqttStatus {
    /// Status from the settings and the runtime state.
    pub fn new(
        settings: &MqttSettings,
        state: MqttState,
        last_error: Option<String>,
        published: u32,
        connected_s: Option<u32>,
    ) -> Self {
        Self {
            enabled: settings.enabled,
            host: settings.host.clone(),
            port: settings.port,
            username: settings.username.clone(),
            password_set: !settings.password.is_empty(),
            base_topic: settings.base_topic.clone(),
            discovery: settings.discovery,
            discovery_prefix: settings.discovery_prefix.clone(),
            client_id: settings.client_id.clone(),
            state,
            last_error,
            published,
            connected_s,
        }
    }
}

/// Seconds to wait before reconnect attempt number `failures` (1-based):
/// 1, 2, 4, 8, ... capped at 60.
pub fn backoff_secs(failures: u32) -> u32 {
    let shift = failures.saturating_sub(1).min(6);
    (1u32 << shift).min(60)
}

/// The client id to use: the setting, or `openebus-` and the last three MAC
/// bytes as lowercase hex.
pub fn client_id(settings: &MqttSettings, mac: [u8; 6]) -> String {
    if settings.client_id.is_empty() {
        format!("openebus-{:02x}{:02x}{:02x}", mac[3], mac[4], mac[5])
    } else {
        settings.client_id.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upd(json: &str) -> MqttSettingsUpdate {
        serde_json::from_str(json).unwrap()
    }

    fn apply(json: &str) -> Result<MqttSettings, MqttSettingsError> {
        MqttSettings::default().apply(&upd(json))
    }

    #[test]
    fn defaults() {
        let s = MqttSettings::default();
        assert!(!s.enabled);
        assert_eq!(s.host, "");
        assert_eq!(s.port, 1883);
        assert_eq!(s.username, "");
        assert_eq!(s.password, "");
        assert_eq!(s.base_topic, "ebus");
        assert!(s.discovery);
        assert_eq!(s.discovery_prefix, "homeassistant");
        assert_eq!(s.client_id, "");
        assert_eq!(s.validate(), Ok(()));
    }

    #[test]
    fn json_roundtrip_and_empty_object() {
        let s = MqttSettings {
            enabled: true,
            host: "broker.local".into(),
            port: 8883,
            username: "u".into(),
            password: "p".into(),
            base_topic: "a/b".into(),
            discovery: false,
            discovery_prefix: "ha".into(),
            client_id: "x1".into(),
        };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<MqttSettings>(&json).unwrap(), s);
        assert_eq!(
            serde_json::from_str::<MqttSettings>("{}").unwrap(),
            MqttSettings::default()
        );
        let old: MqttSettings = serde_json::from_str(r#"{"host":"h","enabled":true}"#).unwrap();
        assert_eq!(old.host, "h");
        assert_eq!(old.port, 1883);
    }

    #[test]
    fn partial_update_keeps_fields() {
        let base =
            apply(r#"{"host":"10.0.0.2","enabled":true,"password":"pw","username":"me"}"#).unwrap();
        let s = base.apply(&upd(r#"{"port":1884}"#)).unwrap();
        assert_eq!(s.port, 1884);
        assert_eq!(s.host, "10.0.0.2");
        assert!(s.enabled);
        assert_eq!(s.password, "pw");
        assert_eq!(s.username, "me");
        let s = s.apply(&upd(r#"{"password":""}"#)).unwrap();
        assert_eq!(s.password, "");
        assert_eq!(s.username, "me");
        assert_eq!(base.apply(&MqttSettingsUpdate::default()).unwrap(), base);
    }

    #[test]
    fn enabling_needs_host() {
        assert_eq!(apply(r#"{"enabled":true}"#), Err(MqttSettingsError::NoHost));
        assert!(apply(r#"{"enabled":true,"host":"b"}"#).is_ok());
        assert!(apply(r#"{"enabled":false}"#).is_ok());
        let on = apply(r#"{"enabled":true,"host":"b"}"#).unwrap();
        assert_eq!(
            on.apply(&upd(r#"{"host":""}"#)),
            Err(MqttSettingsError::NoHost)
        );
    }

    #[test]
    fn host_rules() {
        assert!(apply(r#"{"host":"my-broker.example.com"}"#).is_ok());
        assert!(apply(r#"{"host":"192.168.1.5"}"#).is_ok());
        for bad in ["a b", "a_b", "a/b", "h:1883", "bücher"] {
            let u = MqttSettingsUpdate {
                host: Some(bad.into()),
                ..Default::default()
            };
            assert_eq!(
                MqttSettings::default().apply(&u),
                Err(MqttSettingsError::Host),
                "{bad}"
            );
        }
        let long = MqttSettingsUpdate {
            host: Some("a".repeat(65)),
            ..Default::default()
        };
        assert_eq!(
            MqttSettings::default().apply(&long),
            Err(MqttSettingsError::Host)
        );
        let ok = MqttSettingsUpdate {
            host: Some("a".repeat(64)),
            ..Default::default()
        };
        assert!(MqttSettings::default().apply(&ok).is_ok());
    }

    #[test]
    fn port_rules() {
        assert_eq!(apply(r#"{"port":0}"#), Err(MqttSettingsError::Port));
        assert!(apply(r#"{"port":1}"#).is_ok());
        assert!(apply(r#"{"port":65535}"#).is_ok());
    }

    #[test]
    fn topic_rules() {
        for good in ["ebus", "a/b", "home/ebus/1", "a b"] {
            let u = MqttSettingsUpdate {
                base_topic: Some(good.into()),
                discovery_prefix: Some(good.into()),
                ..Default::default()
            };
            assert!(MqttSettings::default().apply(&u).is_ok(), "{good}");
        }
        let long = "a".repeat(65);
        for bad in [
            "",
            "/a",
            "a/",
            "a//b",
            "a/+/b",
            "a/#",
            "a\0b",
            "/",
            long.as_str(),
        ] {
            let u = MqttSettingsUpdate {
                base_topic: Some(bad.into()),
                ..Default::default()
            };
            assert_eq!(
                MqttSettings::default().apply(&u),
                Err(MqttSettingsError::Topic("base_topic")),
                "{bad:?}"
            );
            let u = MqttSettingsUpdate {
                discovery_prefix: Some(bad.into()),
                ..Default::default()
            };
            assert_eq!(
                MqttSettings::default().apply(&u),
                Err(MqttSettingsError::Topic("discovery_prefix")),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn client_id_rules() {
        assert!(apply(r#"{"client_id":""}"#).is_ok());
        assert!(apply(r#"{"client_id":"my_client-1"}"#).is_ok());
        let max = format!(r#"{{"client_id":"{}"}}"#, "a".repeat(23));
        assert!(apply(&max).is_ok());
        let long = format!(r#"{{"client_id":"{}"}}"#, "a".repeat(24));
        assert_eq!(apply(&long), Err(MqttSettingsError::ClientId));
        assert_eq!(
            apply(r#"{"client_id":"a b"}"#),
            Err(MqttSettingsError::ClientId)
        );
        assert_eq!(
            apply(r#"{"client_id":"a/b"}"#),
            Err(MqttSettingsError::ClientId)
        );
    }

    #[test]
    fn credential_length() {
        let ok = format!(r#"{{"username":"{0}","password":"{0}"}}"#, "x".repeat(64));
        assert!(apply(&ok).is_ok());
        let bad = format!(r#"{{"username":"{}"}}"#, "x".repeat(65));
        assert_eq!(apply(&bad), Err(MqttSettingsError::TooLong("username")));
        let bad = format!(r#"{{"password":"{}"}}"#, "x".repeat(65));
        assert_eq!(apply(&bad), Err(MqttSettingsError::TooLong("password")));
    }

    #[test]
    fn unknown_field_rejected() {
        assert!(serde_json::from_str::<MqttSettingsUpdate>(r#"{"hots":"x"}"#).is_err());
        assert!(serde_json::from_str::<MqttSettingsUpdate>(r#"{"port":"x"}"#).is_err());
        assert!(serde_json::from_str::<MqttSettingsUpdate>("{}").is_ok());
    }

    #[test]
    fn messages() {
        assert_eq!(
            MqttSettingsError::NoHost.message(),
            "enabling MQTT needs a broker host"
        );
        assert!(
            MqttSettingsError::Topic("base_topic")
                .message()
                .starts_with("base_topic ")
        );
        assert!(
            MqttSettingsError::TooLong("password")
                .message()
                .starts_with("password ")
        );
    }

    #[test]
    fn status_json() {
        let s = MqttSettings {
            enabled: true,
            host: "broker".into(),
            username: "me".into(),
            password: "secret".into(),
            ..Default::default()
        };
        let st = MqttStatus::new(&s, MqttState::Connected, None, 42, Some(7));
        assert!(st.password_set);
        let json = serde_json::to_string(&st).unwrap();
        assert_eq!(
            json,
            r#"{"enabled":true,"host":"broker","port":1883,"username":"me","password_set":true,"base_topic":"ebus","discovery":true,"discovery_prefix":"homeassistant","client_id":"","state":"connected","published":42,"connected_s":7}"#
        );
        assert!(!json.contains("secret"));
        assert!(!json.contains("\"password\""));

        let st = MqttStatus::new(
            &MqttSettings::default(),
            MqttState::Error,
            Some("refused".into()),
            0,
            None,
        );
        assert!(!st.password_set);
        let json = serde_json::to_string(&st).unwrap();
        assert!(json.contains(r#""state":"error","last_error":"refused","published":0}"#));
        assert!(!json.contains("connected_s"));
        assert_eq!(serde_json::to_string(&MqttState::Off).unwrap(), "\"off\"");
        assert_eq!(
            serde_json::to_string(&MqttState::Connecting).unwrap(),
            "\"connecting\""
        );
    }

    #[test]
    fn backoff() {
        let seq: alloc::vec::Vec<u32> = (1..=8).map(backoff_secs).collect();
        assert_eq!(seq, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(backoff_secs(0), 1);
        assert_eq!(backoff_secs(u32::MAX), 60);
    }

    #[test]
    fn client_id_choice() {
        let mac = [0x24, 0x6f, 0x28, 0x0a, 0xb1, 0x05];
        let mut s = MqttSettings::default();
        assert_eq!(client_id(&s, mac), "openebus-0ab105");
        s.client_id = "mine".into();
        assert_eq!(client_id(&s, mac), "mine");
    }
}
