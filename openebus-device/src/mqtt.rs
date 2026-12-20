//! MQTT client of the standalone adapter: the settings and the status, and
//! the [`Client`] (state and logic on the HAL: the firmware only adds its
//! task, the simulator one per boot). Hardware independent.

mod client;

pub use client::{Client, Config, SetError};

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

use serde::{Deserialize, Serialize};

/// Longest host name.
pub const MAX_HOST_LEN: usize = 64;
/// Longest user name and password.
pub const MAX_CREDENTIAL_LEN: usize = 64;
/// Longest topic (base topic, discovery prefix).
pub const MAX_TOPIC_LEN: usize = 64;
/// Longest client id (MQTT 3.1 limit).
pub const MAX_CLIENT_ID_LEN: usize = 23;
/// Longest CA certificate (DER bytes).
pub const MAX_CA_LEN: usize = 4096;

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
    /// Connect with TLS (MQTT over TLS 1.3, usually port 8883).
    pub tls: bool,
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
            tls: false,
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
    /// New [`MqttSettings::tls`].
    pub tls: Option<bool>,
    /// CA certificate in PEM; `""` removes it. Not part of [`MqttSettings`]
    /// (the firmware stores it separately as DER), see [`ca_change`].
    pub ca_cert: Option<String>,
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
    /// `ca_cert` is not exactly one valid PEM certificate within [`MAX_CA_LEN`].
    CaCert,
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
            Self::CaCert => "ca_cert must be one PEM certificate (-----BEGIN CERTIFICATE----- ... -----END CERTIFICATE-----) of at most 4096 bytes".to_string(),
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
        if let Some(v) = update.tls {
            s.tls = v;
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
    /// See [`MqttSettings::tls`].
    pub tls: bool,
    /// SHA-256 fingerprint of the CA certificate, see [`fingerprint`] (None: no CA).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_fingerprint: Option<String>,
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
        ca_fingerprint: Option<String>,
    ) -> Self {
        Self {
            enabled: settings.enabled,
            host: settings.host.clone(),
            port: settings.port,
            tls: settings.tls,
            ca_fingerprint,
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

const PEM_BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const PEM_END: &str = "-----END CERTIFICATE-----";

/// The DER bytes of the one certificate in `pem`. Text before BEGIN and after
/// END is ignored; whitespace in the base64 is ignored; more than one
/// certificate is refused.
pub fn parse_ca_pem(pem: &str) -> Result<Vec<u8>, MqttSettingsError> {
    let err = MqttSettingsError::CaCert;
    let start = pem.find(PEM_BEGIN).ok_or(err.clone())? + PEM_BEGIN.len();
    let end = start + pem[start..].find(PEM_END).ok_or(err.clone())?;
    if pem[end + PEM_END.len()..].contains(PEM_BEGIN) || pem[start..end].contains(PEM_BEGIN) {
        return Err(err);
    }
    let b64: String = pem[start..end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    // 4 base64 characters per 3 bytes: refuse before decoding.
    if b64.len() > MAX_CA_LEN.div_ceil(3) * 4 {
        return Err(err);
    }
    let der = STANDARD.decode(b64.as_bytes()).map_err(|_| err.clone())?;
    let total = match der.as_slice() {
        [0x30, l, ..] if *l < 0x80 => 2 + usize::from(*l),
        [0x30, 0x81, l, ..] => 3 + usize::from(*l),
        [0x30, 0x82, h, l, ..] => 4 + (usize::from(*h) << 8 | usize::from(*l)),
        _ => return Err(err),
    };
    if total != der.len() || total > MAX_CA_LEN {
        return Err(err);
    }
    Ok(der)
}

/// What `update` does with the CA certificate: `None` no change (field
/// absent), `Some(None)` remove (`""` or whitespace only), `Some(Some(der))` a
/// new certificate.
pub fn ca_change(
    update: &MqttSettingsUpdate,
) -> Result<Option<Option<Vec<u8>>>, MqttSettingsError> {
    match &update.ca_cert {
        None => Ok(None),
        Some(pem) if pem.trim().is_empty() => Ok(Some(None)),
        Some(pem) => parse_ca_pem(pem).map(|der| Some(Some(der))),
    }
}

/// SHA-256 of `der` as uppercase hex bytes separated by `:`, like
/// `openssl x509 -noout -fingerprint -sha256`.
pub fn fingerprint(der: &[u8]) -> String {
    let mut out = String::new();
    for (i, b) in Sha256::digest(der).iter().enumerate() {
        if i > 0 {
            out.push(':');
        }
        out.push_str(&format!("{b:02X}"));
    }
    out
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
            tls: true,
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
        let st = MqttStatus::new(&s, MqttState::Connected, None, 42, Some(7), None);
        assert!(st.password_set);
        let json = serde_json::to_string(&st).unwrap();
        assert_eq!(
            json,
            r#"{"enabled":true,"host":"broker","port":1883,"tls":false,"username":"me","password_set":true,"base_topic":"ebus","discovery":true,"discovery_prefix":"homeassistant","client_id":"","state":"connected","published":42,"connected_s":7}"#
        );
        assert!(!json.contains("secret"));
        assert!(!json.contains("\"password\""));

        let st = MqttStatus::new(
            &MqttSettings::default(),
            MqttState::Error,
            Some("refused".into()),
            0,
            None,
            Some("AA".into()),
        );
        assert!(!st.password_set);
        let json = serde_json::to_string(&st).unwrap();
        assert!(json.contains(r#""state":"error","last_error":"refused","published":0}"#));
        assert!(!json.contains("connected_s"));
        assert!(json.contains(r#""tls":false,"ca_fingerprint":"AA","username""#));
        assert_eq!(serde_json::to_string(&MqttState::Off).unwrap(), "\"off\"");
        assert_eq!(
            serde_json::to_string(&MqttState::Connecting).unwrap(),
            "\"connecting\""
        );
    }

    const CA_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBeDCCAR+gAwIBAgIUIEYx16fPdzACwpbtJYMzmlyn+jwwCgYIKoZIzj0EAwIw
EjEQMA4GA1UEAwwHdGVzdC1jYTAeFw0yNjExMjgxOTMzMzdaFw0yNjExMjkxOTMz
MzdaMBIxEDAOBgNVBAMMB3Rlc3QtY2EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNC
AAS1U29FJkIWtdBhNT24eUO4GmsCgYDpVU0WsAIMMKhBz+l45OetrHgqhxcpSrBV
vZJYFNfR1e+wlpC7/JueObK8o1MwUTAdBgNVHQ4EFgQUaO4a0Fw9O1DtwBKg8zJS
HqmRYMUwHwYDVR0jBBgwFoAUaO4a0Fw9O1DtwBKg8zJSHqmRYMUwDwYDVR0TAQH/
BAUwAwEB/zAKBggqhkjOPQQDAgNHADBEAiABbP78yMkjOG6xkIqObSMDNH/YIEAL
HGxbYN+LPkxfvQIgMmZfIdj1ny6fLNQru25EPbKd6RrksTDS+5IvLgTMwsA=
-----END CERTIFICATE-----
";
    const CA_FP: &str = "72:D0:0F:3F:9C:33:1F:73:BA:45:AA:CA:D2:AD:77:22:B9:EF:7C:00:B8:9D:2B:8D:2B:2B:CB:91:18:2D:C8:F0";

    fn pem_of(der: &[u8]) -> String {
        format!("{PEM_BEGIN}\n{}\n{PEM_END}\n", STANDARD.encode(der))
    }

    #[test]
    fn tls_setting() {
        assert!(!MqttSettings::default().tls);
        assert!(apply(r#"{"tls":true}"#).unwrap().tls);
        let on = apply(r#"{"tls":true}"#).unwrap();
        assert!(on.apply(&MqttSettingsUpdate::default()).unwrap().tls);
        assert!(!on.apply(&upd(r#"{"tls":false}"#)).unwrap().tls);
        let old: MqttSettings = serde_json::from_str(r#"{"host":"h","port":1883}"#).unwrap();
        assert!(!old.tls);
        // ca_cert is not part of the settings.
        let s = apply(r#"{"ca_cert":"junk"}"#).unwrap();
        assert_eq!(s, MqttSettings::default());
    }

    #[test]
    fn ca_pem_parse() {
        let der = parse_ca_pem(CA_PEM).unwrap();
        assert_eq!(der[0], 0x30);
        assert_eq!(fingerprint(&der), CA_FP);
        assert!(der.len() <= MAX_CA_LEN);

        let crlf = CA_PEM.replace('\n', "\r\n");
        assert_eq!(parse_ca_pem(&crlf).unwrap(), der);
        let text = format!("subject=CN = test-ca\n{CA_PEM}trailing text\n");
        assert_eq!(parse_ca_pem(&text).unwrap(), der);
        let spaced = CA_PEM.replace('\n', " \t\r\n  ");
        assert_eq!(parse_ca_pem(&spaced).unwrap(), der);
    }

    #[test]
    fn ca_pem_refused() {
        let err = Err(MqttSettingsError::CaCert);
        assert_eq!(parse_ca_pem(""), err);
        assert_eq!(parse_ca_pem("hello"), err);
        // Two certificates (a chain).
        assert_eq!(parse_ca_pem(&format!("{CA_PEM}{CA_PEM}")), err);
        // No END.
        assert_eq!(parse_ca_pem(&CA_PEM.replace(PEM_END, "")), err);
        // Garbage base64.
        assert_eq!(parse_ca_pem(&format!("{PEM_BEGIN}\n!!!!\n{PEM_END}")), err);
        assert_eq!(parse_ca_pem(&format!("{PEM_BEGIN}\n{PEM_END}")), err);
        // Truncated and extended DER.
        let der = parse_ca_pem(CA_PEM).unwrap();
        assert_eq!(parse_ca_pem(&pem_of(&der[..der.len() - 1])), err);
        let mut longer = der.clone();
        longer.push(0);
        assert_eq!(parse_ca_pem(&pem_of(&longer)), err);
        // Not a SEQUENCE.
        let mut other = der.clone();
        other[0] = 0x31;
        assert_eq!(parse_ca_pem(&pem_of(&other)), err);
        // Too long: valid framing, one byte over the limit.
        let mut big = alloc::vec![0x30, 0x82, 0x0F, 0xFD];
        big.resize(MAX_CA_LEN + 1, 0);
        assert_eq!(parse_ca_pem(&pem_of(&big)), err);
        // Exactly at the limit is fine.
        let mut max = alloc::vec![0x30, 0x82, 0x0F, 0xFC];
        max.resize(MAX_CA_LEN, 0);
        assert_eq!(parse_ca_pem(&pem_of(&max)).unwrap(), max);
    }

    #[test]
    fn ca_change_cases() {
        assert_eq!(ca_change(&MqttSettingsUpdate::default()), Ok(None));
        assert_eq!(ca_change(&upd(r#"{"ca_cert":""}"#)), Ok(Some(None)));
        assert_eq!(ca_change(&upd(r#"{"ca_cert":" \n "}"#)), Ok(Some(None)));
        let u = MqttSettingsUpdate {
            ca_cert: Some(CA_PEM.into()),
            ..Default::default()
        };
        let der = parse_ca_pem(CA_PEM).unwrap();
        assert_eq!(ca_change(&u), Ok(Some(Some(der))));
        assert_eq!(
            ca_change(&upd(r#"{"ca_cert":"nope"}"#)),
            Err(MqttSettingsError::CaCert)
        );
    }

    #[test]
    fn ca_message() {
        assert!(
            MqttSettingsError::CaCert
                .message()
                .starts_with("ca_cert must be one PEM")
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
