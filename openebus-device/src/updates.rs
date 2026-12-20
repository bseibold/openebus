//! Automatic firmware updates from a server (design: `docs/updates.md`):
//! settings, server URL, manifest, the "is it newer" decision, the schedule
//! and the status. Hardware independent. The state and the task are the
//! [`Updater`] (on the HAL; the firmware's `firmware/src/updates.rs` and the
//! simulator only add the hardware), the HTTP client is in [`client`], the
//! checks of the downloaded image in [`crate::ota`]
//! ([`crate::ota::Source::Server`]).

use alloc::format;
use alloc::string::{String, ToString};

use serde::{Deserialize, Serialize};

pub mod client;
mod updater;

pub use updater::{Config, Ctx, Host, Updater, missing_types};

/// Check interval if not set (hours).
pub const DEFAULT_INTERVAL_H: u32 = 24;
/// Allowed check intervals (hours).
pub const INTERVAL_H: core::ops::RangeInclusive<u32> = 1..=168;
/// Longest channel name.
pub const MAX_CHANNEL_LEN: usize = 15;
/// Longest server URL.
pub const MAX_SERVER_LEN: usize = 128;
/// Largest manifest the client accepts (bytes).
pub const MAX_MANIFEST_LEN: usize = 2048;
/// The manifest format understood by this firmware.
pub const MANIFEST_FORMAT: u32 = 1;
/// An install is postponed if a WebSocket client sent on the bus within
/// this time (seconds).
pub const BUSY_WINDOW_SECS: u64 = 60;

// ---------------------------------------------------------------------------
// Settings

/// Why a setting is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsError {
    /// Not `[a-z0-9-]{1,15}`.
    Channel,
    /// Not an `http://` or `https://` URL with host, optional port and path.
    Server,
    /// Not in 1..=168.
    Interval,
    /// Automatic updates need a server (none set, no default compiled in).
    NoServer,
}

impl SettingsError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Channel => "channel must be 1 to 15 characters of a-z, 0-9 and -",
            Self::Server => {
                "server must be an http:// or https:// URL (host[:port]/path, at most 128 characters)"
            }
            Self::Interval => "interval must be 1 to 168 hours",
            Self::NoServer => "no update server: set one before switching automatic updates on",
        }
    }
}

impl core::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

/// Whether `channel` is a valid channel name: `[a-z0-9-]{1,15}`.
pub fn validate_channel(channel: &str) -> Result<(), SettingsError> {
    let ok = (1..=MAX_CHANNEL_LEN).contains(&channel.len())
        && channel
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok.then_some(()).ok_or(SettingsError::Channel)
}

/// The stored settings. Empty `channel` / `server` mean "the build's
/// default".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Settings {
    pub auto: bool,
    pub channel: String,
    pub server: String,
    pub interval_h: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto: false,
            channel: String::new(),
            server: String::new(),
            interval_h: DEFAULT_INTERVAL_H,
        }
    }
}

/// A change request (`POST /api/updates`); absent fields stay as they are,
/// an empty `channel` or `server` selects the build's default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SettingsUpdate {
    pub auto: Option<bool>,
    pub channel: Option<String>,
    pub server: Option<String>,
    pub interval_h: Option<u32>,
}

impl Settings {
    /// The channel followed: the setting, or `default_channel`.
    pub fn effective_channel<'a>(&'a self, default_channel: &'a str) -> &'a str {
        if self.channel.is_empty() {
            default_channel
        } else {
            &self.channel
        }
    }

    /// The server used: the setting, or `default_server` (may be empty).
    pub fn effective_server<'a>(&'a self, default_server: &'a str) -> &'a str {
        if self.server.is_empty() {
            default_server
        } else {
            &self.server
        }
    }

    /// Values read from storage; invalid or missing ones are replaced by
    /// the default (and automatic updates stay off without a server).
    pub fn from_stored(
        auto: Option<u8>,
        channel: Option<String>,
        server: Option<String>,
        interval_h: Option<u32>,
        default_server: &str,
    ) -> Self {
        let mut s = Self::default();
        if let Some(c) = channel.filter(|c| validate_channel(c).is_ok()) {
            s.channel = c;
        }
        if let Some(v) = server.filter(|v| ServerUrl::parse(v).is_ok()) {
            s.server = v;
        }
        if let Some(h) = interval_h.filter(|h| INTERVAL_H.contains(h)) {
            s.interval_h = h;
        }
        s.auto = auto == Some(1) && ServerUrl::parse(s.effective_server(default_server)).is_ok();
        s
    }

    /// The settings after `update`, validated as a whole; `self` is not
    /// changed. Automatic updates cannot be switched on without a server
    /// (`default_server` counts if none is set).
    pub fn apply(
        &self,
        update: &SettingsUpdate,
        default_server: &str,
    ) -> Result<Self, SettingsError> {
        let mut new = self.clone();
        if let Some(auto) = update.auto {
            new.auto = auto;
        }
        if let Some(channel) = &update.channel {
            let channel = channel.trim();
            if !channel.is_empty() {
                validate_channel(channel)?;
            }
            new.channel = channel.to_string();
        }
        if let Some(server) = &update.server {
            let server = server.trim();
            if !server.is_empty() {
                ServerUrl::parse(server)?;
            }
            new.server = server.to_string();
        }
        if let Some(h) = update.interval_h {
            if !INTERVAL_H.contains(&h) {
                return Err(SettingsError::Interval);
            }
            new.interval_h = h;
        }
        if new.auto && ServerUrl::parse(new.effective_server(default_server)).is_err() {
            return Err(SettingsError::NoServer);
        }
        Ok(new)
    }
}

// ---------------------------------------------------------------------------
// Server URL

/// A parsed server base URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerUrl {
    pub https: bool,
    pub host: String,
    pub port: u16,
    /// Base path without trailing slash: empty or `/a/b`.
    pub path: String,
}

impl ServerUrl {
    /// Parses `http://host[:port][/path]` or `https://...`. No user info,
    /// query or fragment; the host is a name or an IPv4 address.
    pub fn parse(url: &str) -> Result<Self, SettingsError> {
        let bad = SettingsError::Server;
        if url.is_empty() || url.len() > MAX_SERVER_LEN {
            return Err(bad);
        }
        let (https, rest) = if let Some(rest) = strip_prefix_ci(url, "http://") {
            (false, rest)
        } else if let Some(rest) = strip_prefix_ci(url, "https://") {
            (true, rest)
        } else {
            return Err(bad);
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => {
                let port: u16 = port.parse().map_err(|_| bad)?;
                if port == 0 || !port_digits(authority) {
                    return Err(bad);
                }
                (host, port)
            }
            None => (authority, if https { 443 } else { 80 }),
        };
        let host_ok = !host.is_empty()
            && !host.starts_with(['.', '-'])
            && !host.ends_with(['.', '-'])
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_');
        if !host_ok {
            return Err(bad);
        }
        let path = path.trim_end_matches('/');
        let path_ok = path.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'~' | b'/' | b'%')
        }) && !path.contains("//")
            && !path.split('/').any(|s| s == "." || s == "..");
        if !path_ok {
            return Err(bad);
        }
        Ok(Self {
            https,
            host: host.to_string(),
            port,
            path: path.to_string(),
        })
    }

    /// Path of `<base>/<board>/<channel>/<file>`.
    pub fn file_path(&self, board: &str, channel: &str, file: &str) -> String {
        format!("{}/{board}/{channel}/{file}", self.path)
    }

    /// Path of the channel's manifest.
    pub fn manifest_path(&self, board: &str, channel: &str) -> String {
        self.file_path(board, channel, "manifest.json")
    }

    /// Value of the `Host` header.
    pub fn host_header(&self) -> String {
        let default = if self.https { 443 } else { 80 };
        if self.port == default {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

fn port_digits(authority: &str) -> bool {
    authority
        .split_once(':')
        .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

// ---------------------------------------------------------------------------
// Manifest and decision

/// `manifest.json` of a channel. Not signed: only used to decide whether to
/// download; everything that matters is checked again in the signed image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub board: String,
    pub channel: String,
    pub version: String,
    pub build_time: u64,
    #[serde(default)]
    pub secure_version: u32,
    pub commit: String,
    /// Built with uncommitted changes: `build_time` is the time of the
    /// build, not the commit time.
    #[serde(default)]
    pub dirty: bool,
    /// Size of the signed image file in bytes.
    pub size: u32,
    /// CRC-32 (zlib) of the whole image file.
    pub crc32: u32,
    /// File name relative to the manifest's directory.
    pub file: String,
}

/// Why a manifest is unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestError {
    /// Not JSON of the expected shape.
    Json,
    /// `format` is not [`MANIFEST_FORMAT`].
    Format(u32),
    /// Invalid `board`, `channel`, `version`/`commit` or `file`.
    Field(&'static str),
}

impl ManifestError {
    pub fn message(&self) -> String {
        match self {
            Self::Json => "manifest is not valid JSON".to_string(),
            Self::Format(v) => format!("manifest format {v} is not supported"),
            Self::Field(f) => format!("manifest field {f} is invalid"),
        }
    }
}

impl Manifest {
    /// Parses and validates a manifest.
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        let m: Self = serde_json::from_slice(bytes).map_err(|_| ManifestError::Json)?;
        if m.format != MANIFEST_FORMAT {
            return Err(ManifestError::Format(m.format));
        }
        let text = |s: &str, max: usize| {
            !s.is_empty() && s.len() < max && s.bytes().all(|b| (0x21..0x7f).contains(&b))
        };
        if !text(&m.board, 16) {
            return Err(ManifestError::Field("board"));
        }
        if validate_channel(&m.channel).is_err() {
            return Err(ManifestError::Field("channel"));
        }
        if !text(&m.version, 32) {
            return Err(ManifestError::Field("version"));
        }
        if !text(&m.commit, 16) {
            return Err(ManifestError::Field("commit"));
        }
        if !valid_file_name(&m.file) {
            return Err(ManifestError::Field("file"));
        }
        Ok(m)
    }
}

/// A plain file name in the manifest's directory.
fn valid_file_name(file: &str) -> bool {
    (1..=96).contains(&file.len())
        && !file.starts_with('.')
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// What the running firmware is, for the decision.
#[derive(Debug, Clone, Copy)]
pub struct RunningBuild<'a> {
    pub board: &'a str,
    pub build_time: u64,
    pub secure_version: u32,
    /// Size of the slot an update goes into.
    pub slot_size: u32,
    /// Build time of a firmware that was rolled back: not offered again.
    pub rolled_back: Option<u64>,
}

/// Why an offered manifest is refused (a server problem, not "up to date").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The manifest is for another board.
    Board,
    /// The manifest is not for the selected channel.
    Channel,
    /// A lower `secure_version` than the running firmware's.
    SecureVersion,
    /// Does not fit the slot, or not a plausible signed image size.
    Size,
}

impl Refusal {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Board => "server offers an image for another board",
            Self::Channel => "server offers an image for another channel",
            Self::SecureVersion => "server offers a lower secure version",
            Self::Size => "offered image does not fit the update slot",
        }
    }
}

/// Result of comparing a manifest with the running firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Nothing newer.
    UpToDate,
    /// The offered build was installed and rolled back before (it did not
    /// work on this adapter): not installed again automatically.
    RolledBack,
    /// A newer image is offered.
    Available,
    Refused(Refusal),
}

/// Whether `manifest` offers an update for `running` on `channel`. Only
/// decides whether to download: the image is checked again after the
/// download ([`crate::ota::Source::Server`]).
pub fn decide(manifest: &Manifest, running: &RunningBuild<'_>, channel: &str) -> Decision {
    if manifest.board != running.board {
        return Decision::Refused(Refusal::Board);
    }
    if manifest.channel != channel {
        return Decision::Refused(Refusal::Channel);
    }
    if manifest.build_time <= running.build_time {
        return Decision::UpToDate;
    }
    if running.rolled_back == Some(manifest.build_time) {
        return Decision::RolledBack;
    }
    if manifest.secure_version < running.secure_version {
        return Decision::Refused(Refusal::SecureVersion);
    }
    let size = manifest.size as usize;
    if manifest.size > running.slot_size || !size.is_multiple_of(4096) || size < 8192 {
        return Decision::Refused(Refusal::Size);
    }
    Decision::Available
}

// ---------------------------------------------------------------------------
// Schedule

/// Seconds between checks.
pub fn interval_secs(interval_h: u32) -> u64 {
    u64::from(interval_h.clamp(*INTERVAL_H.start(), *INTERVAL_H.end())) * 3600
}

/// Uptime at which the next check is due: `delay_secs` from `now_secs` plus
/// a random offset of up to 10 % of `delay_secs` (`random` is any random
/// 32-bit value), so many adapters do not ask at once.
pub fn next_check_at(now_secs: u64, delay_secs: u64, random: u32) -> u64 {
    now_secs + delay_secs + u64::from(random) % (delay_secs / 10 + 1)
}

/// Whether an install must wait: a client sent on the bus (uptime in
/// seconds) within the last [`BUSY_WINDOW_SECS`].
pub fn postpone_install(now_secs: u64, last_client_send_secs: Option<u64>) -> bool {
    last_client_send_secs.is_some_and(|t| now_secs.saturating_sub(t) < BUSY_WINDOW_SECS)
}

/// Unix seconds of an HTTP `Date` header (IMF-fixdate, `Sun, 06 Nov 1994
/// 08:49:37 GMT`).
pub fn parse_http_date(date: &str) -> Option<u64> {
    let (_, rest) = date.trim().split_once(", ")?;
    let mut it = rest.split(' ');
    let day: u64 = it.next()?.parse().ok()?;
    let name = it.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == name)? as u64
        + 1;
    let year: u64 = it.next()?.parse().ok()?;
    let mut time = it.next()?.split(':');
    let (h, mi, s): (u64, u64, u64) = (
        time.next()?.parse().ok()?,
        time.next()?.parse().ok()?,
        time.next()?.parse().ok()?,
    );
    if it.next()? != "GMT" || it.next().is_some() || time.next().is_some() {
        return None;
    }
    if !(1..=31).contains(&day) || h > 23 || mi > 59 || s > 60 || !(1970..=2200).contains(&year) {
        return None;
    }
    // days from civil (Howard Hinnant)
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86400 + h * 3600 + mi * 60 + s)
}

// ---------------------------------------------------------------------------
// Status

/// Outcome of the last check or install.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LastResult {
    #[serde(rename = "up-to-date")]
    UpToDate,
    #[serde(rename = "available")]
    Available,
    #[serde(rename = "installed")]
    Installed,
    #[serde(rename = "error")]
    Error,
}

impl LastResult {
    pub fn name(&self) -> &'static str {
        match self {
            Self::UpToDate => "up-to-date",
            Self::Available => "available",
            Self::Installed => "installed",
            Self::Error => "error",
        }
    }
}

/// An update the server offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Available {
    pub version: String,
    pub build_time: u64,
    /// What `build_time` is: `"commit"` (the commit time) or `"build"`.
    pub time_kind: &'static str,
    pub channel: String,
}

impl Available {
    pub fn from_manifest(m: &Manifest) -> Self {
        Self {
            version: m.version.clone(),
            build_time: m.build_time,
            time_kind: if m.dirty { "build" } else { "commit" },
            channel: m.channel.clone(),
        }
    }
}

/// The `updates` object of the status JSON and of `GET /api/updates`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct UpdatesStatus {
    pub auto: bool,
    /// The channel followed (the setting, or the build's).
    pub channel: String,
    /// The build's channel (what an empty setting means).
    pub default_channel: String,
    /// The server used (the setting, or the build's); empty: none.
    pub server: String,
    /// The setting as stored; empty: use the build's default.
    pub server_setting: String,
    /// The build's default server; empty: none.
    pub default_server: String,
    pub interval_h: u32,
    /// Time of the last check: Unix seconds if the clock is known (from the
    /// server's `Date` header), else seconds since boot (`clock`).
    pub last_check: Option<u64>,
    /// `"unix"` or `"uptime"`.
    pub clock: &'static str,
    pub last_result: Option<LastResult>,
    pub last_error: Option<String>,
    pub available: Option<Available>,
    /// `"checking"`, `"downloading"` or `null`.
    pub busy: Option<&'static str>,
}

impl UpdatesStatus {
    /// Compact text for the status page (`updates:` line).
    pub fn summary(&self) -> String {
        let mut s = String::from(if self.auto { "auto" } else { "manual" });
        if self.server.is_empty() {
            s.push_str(", no server");
        } else {
            s.push_str(&format!(", {} / {}", self.server, self.channel));
        }
        if let Some(r) = self.last_result {
            s.push_str(", last: ");
            s.push_str(r.name());
            if let Some(a) = &self.available {
                s.push_str(&format!(" {}", a.version));
            }
            if let Some(e) = &self.last_error {
                s.push_str(&format!(" ({e})"));
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNNING: RunningBuild<'static> = RunningBuild {
        board: "ebus-v5",
        build_time: 1_000,
        secure_version: 1,
        slot_size: 0x1f0000,
        rolled_back: None,
    };

    fn manifest() -> Manifest {
        Manifest {
            format: 1,
            board: "ebus-v5".into(),
            channel: "release".into(),
            version: "0.2.0".into(),
            build_time: 2_000,
            secure_version: 1,
            commit: "5b6ef7fc".into(),
            dirty: false,
            size: 933_888,
            crc32: 2_750_441_296,
            file: "openebus-ebus-v5-0.2.0.bin".into(),
        }
    }

    #[test]
    fn channel_names() {
        for ok in [
            "release",
            "beta",
            "dev",
            "a",
            "my-chan-1",
            "123456789012345",
        ] {
            assert_eq!(validate_channel(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "Release",
            "a b",
            "a_b",
            "a/b",
            "1234567890123456",
            "ä",
            "a.b",
        ] {
            assert_eq!(validate_channel(bad), Err(SettingsError::Channel), "{bad}");
        }
    }

    #[test]
    fn urls() {
        let u = ServerUrl::parse("http://updates.example/openebus").unwrap();
        assert_eq!(
            u,
            ServerUrl {
                https: false,
                host: "updates.example".into(),
                port: 80,
                path: "/openebus".into()
            }
        );
        assert_eq!(
            u.manifest_path("ebus-v5", "beta"),
            "/openebus/ebus-v5/beta/manifest.json"
        );
        assert_eq!(u.host_header(), "updates.example");
        let u = ServerUrl::parse("HTTPS://10.0.2.1:8443/a/b/").unwrap();
        assert!(u.https);
        assert_eq!(
            (u.host.as_str(), u.port, u.path.as_str()),
            ("10.0.2.1", 8443, "/a/b")
        );
        assert_eq!(u.host_header(), "10.0.2.1:8443");
        let u = ServerUrl::parse("https://x.org").unwrap();
        assert_eq!((u.port, u.path.as_str()), (443, ""));
        assert_eq!(u.file_path("b", "c", "f.bin"), "/b/c/f.bin");
        let u = ServerUrl::parse("http://h:80").unwrap();
        assert_eq!(u.host_header(), "h");
    }

    #[test]
    fn bad_urls() {
        for bad in [
            "",
            "updates.example",
            "ftp://x/y",
            "http://",
            "http:///path",
            "http://host:/x",
            "http://host:0/x",
            "http://host:99999/x",
            "http://host:8a/x",
            "http://user@host/x",
            "http://host/x?y=1",
            "http://host/x#f",
            "http://host/a/../b",
            "http://host//b",
            "http://host/a b",
            "http://[::1]/x",
            "http://-host/x",
            "http://host\r\nX: y/",
        ] {
            assert_eq!(ServerUrl::parse(bad), Err(SettingsError::Server), "{bad:?}");
        }
        let long = format!("http://h/{}", "a".repeat(MAX_SERVER_LEN));
        assert!(ServerUrl::parse(&long).is_err());
    }

    #[test]
    fn settings_defaults_and_apply() {
        let s = Settings::default();
        assert!(!s.auto);
        assert_eq!(s.interval_h, 24);
        assert_eq!(s.effective_channel("release"), "release");
        assert_eq!(s.effective_server(""), "");

        // auto without a server: refused
        let on = SettingsUpdate {
            auto: Some(true),
            ..Default::default()
        };
        assert_eq!(s.apply(&on, ""), Err(SettingsError::NoServer));
        // the build's default server is enough
        let n = s.apply(&on, "http://d.example/x").unwrap();
        assert!(n.auto && n.server.is_empty());
        // or one set together
        let both = SettingsUpdate {
            auto: Some(true),
            server: Some(" http://s.example ".into()),
            channel: Some("beta".into()),
            interval_h: Some(168),
        };
        let n = s.apply(&both, "").unwrap();
        assert_eq!(
            n,
            Settings {
                auto: true,
                channel: "beta".into(),
                server: "http://s.example".into(),
                interval_h: 168
            }
        );
        assert_eq!(n.effective_channel("release"), "beta");
        // emptying the server while auto is on is refused (no default)
        let clear = SettingsUpdate {
            server: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(n.apply(&clear, ""), Err(SettingsError::NoServer));
        assert!(n.apply(&clear, "http://d").is_ok());
        // empty channel: default again
        let clear = SettingsUpdate {
            channel: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(n.apply(&clear, "").unwrap().channel, "");
    }

    #[test]
    fn settings_validation() {
        let s = Settings::default();
        let upd = |channel: Option<&str>, server: Option<&str>, h: Option<u32>| SettingsUpdate {
            auto: None,
            channel: channel.map(Into::into),
            server: server.map(Into::into),
            interval_h: h,
        };
        assert_eq!(
            s.apply(&upd(Some("Bad"), None, None), ""),
            Err(SettingsError::Channel)
        );
        assert_eq!(
            s.apply(&upd(None, Some("nope"), None), ""),
            Err(SettingsError::Server)
        );
        assert_eq!(
            s.apply(&upd(None, None, Some(0)), ""),
            Err(SettingsError::Interval)
        );
        assert_eq!(
            s.apply(&upd(None, None, Some(169)), ""),
            Err(SettingsError::Interval)
        );
        assert_eq!(
            s.apply(&upd(None, None, Some(1)), "").unwrap().interval_h,
            1
        );
        // unchanged on error
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn settings_json() {
        let u: SettingsUpdate =
            serde_json::from_str(r#"{"auto":true,"interval_h":12,"extra":1}"#).unwrap();
        assert_eq!(u.auto, Some(true));
        assert_eq!(u.interval_h, Some(12));
        assert_eq!(u.channel, None);
    }

    #[test]
    fn from_stored_sanitizes() {
        let s = Settings::from_stored(
            Some(1),
            Some("beta".into()),
            Some("http://x".into()),
            Some(6),
            "",
        );
        assert!(s.auto);
        assert_eq!(
            (s.channel.as_str(), s.server.as_str(), s.interval_h),
            ("beta", "http://x", 6)
        );
        // garbage is dropped, auto needs a server
        let s = Settings::from_stored(
            Some(1),
            Some("BAD!".into()),
            Some("junk".into()),
            Some(0),
            "",
        );
        assert_eq!(s, Settings::default());
        let s = Settings::from_stored(Some(1), None, None, None, "http://d");
        assert!(s.auto);
        let s = Settings::from_stored(None, None, None, None, "http://d");
        assert!(!s.auto);
    }

    #[test]
    fn manifest_parse() {
        let json = r#"{"format":1,"board":"ebus-v5","channel":"release","version":"0.2.0",
            "build_time":1795853138,"secure_version":0,"commit":"5b6ef7fc","size":933888,
            "crc32":2750441296,"file":"openebus-ebus-v5-0.2.0.bin","future":true}"#;
        let m = Manifest::parse(json.as_bytes()).unwrap();
        assert_eq!(m.build_time, 1_795_853_138);
        assert_eq!(m.crc32, 2_750_441_296);
        assert_eq!(m.file, "openebus-ebus-v5-0.2.0.bin");
        // secure_version is optional
        let no_sv = json.replace(r#""secure_version":0,"#, "");
        assert_eq!(Manifest::parse(no_sv.as_bytes()).unwrap().secure_version, 0);
        // round trip
        let again = serde_json::to_vec(&m).unwrap();
        assert_eq!(Manifest::parse(&again).unwrap(), m);
    }

    #[test]
    fn manifest_rejects() {
        assert_eq!(Manifest::parse(b"nope"), Err(ManifestError::Json));
        assert_eq!(Manifest::parse(b"{}"), Err(ManifestError::Json));
        let good = serde_json::to_string(&manifest()).unwrap();
        assert!(Manifest::parse(good.as_bytes()).is_ok());
        let bad =
            |from: &str, to: &str| Manifest::parse(good.replace(from, to).as_bytes()).unwrap_err();
        assert_eq!(
            bad("\"format\":1", "\"format\":2"),
            ManifestError::Format(2)
        );
        assert_eq!(bad("release", "Rel ease"), ManifestError::Field("channel"));
        assert_eq!(
            bad("ebus-v5\",\"channel", "\",\"channel"),
            ManifestError::Field("board")
        );
        assert_eq!(
            bad("openebus-ebus-v5-0.2.0.bin", "../x.bin"),
            ManifestError::Field("file")
        );
        assert_eq!(
            bad("openebus-ebus-v5-0.2.0.bin", "a/b.bin"),
            ManifestError::Field("file")
        );
        assert_eq!(
            bad("openebus-ebus-v5-0.2.0.bin", ".hidden"),
            ManifestError::Field("file")
        );
        assert_eq!(bad("\"size\":933888", "\"size\":-1"), ManifestError::Json);
    }

    #[test]
    fn decisions() {
        let m = manifest();
        assert_eq!(decide(&m, &RUNNING, "release"), Decision::Available);
        // same or older build: up to date
        for t in [1_000, 999, 0] {
            let m = Manifest {
                build_time: t,
                ..manifest()
            };
            assert_eq!(decide(&m, &RUNNING, "release"), Decision::UpToDate);
        }
        let m2 = Manifest {
            board: "other".into(),
            ..manifest()
        };
        assert_eq!(
            decide(&m2, &RUNNING, "release"),
            Decision::Refused(Refusal::Board)
        );
        assert_eq!(
            decide(&m, &RUNNING, "beta"),
            Decision::Refused(Refusal::Channel)
        );
        let m2 = Manifest {
            secure_version: 0,
            ..manifest()
        };
        assert_eq!(
            decide(&m2, &RUNNING, "release"),
            Decision::Refused(Refusal::SecureVersion)
        );
        let m2 = Manifest {
            secure_version: 5,
            ..manifest()
        };
        assert_eq!(decide(&m2, &RUNNING, "release"), Decision::Available);
        for size in [0x1f0000 + 4096, 4096, 933_889, 0] {
            let m2 = Manifest { size, ..manifest() };
            assert_eq!(
                decide(&m2, &RUNNING, "release"),
                Decision::Refused(Refusal::Size),
                "{size}"
            );
        }
        let m2 = Manifest {
            size: 0x1f0000,
            ..manifest()
        };
        assert_eq!(decide(&m2, &RUNNING, "release"), Decision::Available);
    }

    #[test]
    fn rolled_back_build_is_not_offered_again() {
        let m = manifest();
        let running = RunningBuild {
            rolled_back: Some(2_000),
            ..RUNNING
        };
        assert_eq!(decide(&m, &running, "release"), Decision::RolledBack);
        // a different (newer) build is offered
        let newer = Manifest {
            build_time: 2_001,
            ..manifest()
        };
        assert_eq!(decide(&newer, &running, "release"), Decision::Available);
        // the mark of another build does not matter
        let other = RunningBuild {
            rolled_back: Some(1_500),
            ..RUNNING
        };
        assert_eq!(decide(&m, &other, "release"), Decision::Available);
        // older than the running build: up to date, as before
        let old = RunningBuild {
            rolled_back: Some(500),
            ..RUNNING
        };
        let m = Manifest {
            build_time: 500,
            ..manifest()
        };
        assert_eq!(decide(&m, &old, "release"), Decision::UpToDate);
    }

    #[test]
    fn schedule() {
        assert_eq!(interval_secs(24), 86_400);
        assert_eq!(interval_secs(0), 3600);
        assert_eq!(interval_secs(1000), 168 * 3600);
        // jitter stays within 10 %
        for r in [0, 1, 17, u32::MAX, 123_456_789] {
            let at = next_check_at(500, 3600, r);
            assert!((4100..=4100 + 360).contains(&at), "{at}");
        }
        assert_eq!(next_check_at(0, 180, 0), 180);
        assert_eq!(next_check_at(10, 0, u32::MAX), 10);
        assert_eq!(next_check_at(0, 100, 10), 110);
        // different random values spread
        assert_ne!(next_check_at(0, 86_400, 1), next_check_at(0, 86_400, 2));
    }

    #[test]
    fn postponing() {
        assert!(!postpone_install(1000, None));
        assert!(postpone_install(1000, Some(1000)));
        assert!(postpone_install(1000, Some(941)));
        assert!(!postpone_install(1000, Some(940)));
        assert!(!postpone_install(1000, Some(0)));
        // a time in the future (clock never goes back, but stay safe)
        assert!(postpone_install(10, Some(20)));
    }

    #[test]
    fn http_dates() {
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            parse_http_date("Sat, 29 Feb 2020 12:00:00 GMT"),
            Some(1_582_977_600)
        );
        assert_eq!(
            parse_http_date("Sat, 28 Nov 2026 10:30:00 GMT"),
            Some(1_795_861_800)
        );
        for bad in [
            "",
            "garbage",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 06 Foo 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 25:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49 GMT",
        ] {
            assert_eq!(parse_http_date(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn status_json_and_summary() {
        let s = UpdatesStatus {
            auto: true,
            channel: "release".into(),
            server: "http://u".into(),
            interval_h: 24,
            last_check: Some(5),
            clock: "uptime",
            last_result: Some(LastResult::Available),
            available: Some(Available::from_manifest(&manifest())),
            ..Default::default()
        };
        let v: serde_json::Value = serde_json::to_value(&s).unwrap();
        assert_eq!(v["last_result"], "available");
        assert_eq!(v["available"]["version"], "0.2.0");
        assert_eq!(v["last_error"], serde_json::Value::Null);
        assert_eq!(v["clock"], "uptime");
        assert_eq!(
            serde_json::to_value(LastResult::UpToDate).unwrap(),
            "up-to-date"
        );
        assert_eq!(
            s.summary(),
            "auto, http://u / release, last: available 0.2.0"
        );
        assert_eq!(UpdatesStatus::default().summary(), "manual, no server");
    }
}
