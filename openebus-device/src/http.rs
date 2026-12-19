//! Minimal HTTP/1.1 request parsing and routing for the device's server.

use alloc::format;
use alloc::string::String;

use base64::Engine;

/// Max size of request line + headers.
pub const MAX_HEAD: usize = 1536;

/// A parsed request head; `body` holds body bytes that arrived with the head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub content_length: Option<usize>,
    /// `Sec-WebSocket-Key` of a WebSocket upgrade request (`Upgrade: websocket`).
    pub ws_key: Option<&'a str>,
    /// Value of the `Authorization` header.
    pub authorization: Option<&'a str>,
    /// Value of the `Cookie` header (the session, see [`crate::session`]).
    pub cookie: Option<&'a str>,
    pub body: &'a [u8],
}

impl Request<'_> {
    /// Value of a query parameter (not URL-decoded).
    pub fn query_param(&self, key: &str) -> Option<&str> {
        self.query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    }
}

/// Parses the head once `buf` contains it completely (`None` otherwise, or
/// if the head is malformed).
pub fn parse(buf: &[u8]) -> Option<Request<'_>> {
    let head_end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = core::str::from_utf8(&buf[..head_end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?;
    let target = request_line.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut content_length = None;
    let mut ws_key = None;
    let mut authorization = None;
    let mut cookie = None;
    let mut upgrade = false;
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        let (name, value) = (name.trim(), value.trim());
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse().ok();
        } else if name.eq_ignore_ascii_case("sec-websocket-key") {
            ws_key = Some(value);
        } else if name.eq_ignore_ascii_case("authorization") {
            authorization = Some(value);
        } else if name.eq_ignore_ascii_case("cookie") {
            cookie = Some(value);
        } else if name.eq_ignore_ascii_case("upgrade") {
            upgrade = value.eq_ignore_ascii_case("websocket");
        }
    }
    Some(Request {
        method,
        path,
        query,
        content_length,
        ws_key: ws_key.filter(|_| upgrade),
        authorization,
        cookie,
        body: &buf[head_end + 4..],
    })
}

/// What to do with a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route<'a> {
    /// `GET` of a file of the web interface (`/` is `index.html`).
    File(&'a str),
    /// `GET /api/log`: the buffered log as text.
    Log,
    /// `GET /status`: status as text (for curl).
    StatusText,
    /// `GET /api/status`: status as JSON.
    Status,
    /// `GET /api/login/challenge`: a login challenge (`openebus_api::auth`).
    LoginChallenge,
    /// `POST /api/login`: `{"nonce", "proof"}` (or `{"password"}` in plain
    /// text, if allowed): on success a session cookie (200, else 401).
    Login,
    /// `POST /api/login/button`: start a button login (a pending session
    /// cookie; 409 while another one waits).
    ButtonLogin,
    /// `POST /api/logout`: end the session.
    Logout,
    /// `POST /api/config`: change eBUS settings (JSON as the WebSocket API's).
    Config,
    /// `POST /api/wifi`: `{"ssid": .., "password": ..}`, then restart.
    Wifi,
    /// `POST /api/wifi/forget`: restart into the setup access point.
    WifiForget,
    /// `POST /api/factory-reset`: `{"keep_wifi": bool}` (optional): delete
    /// all settings, then restart.
    FactoryReset,
    /// `POST /api/password`: `{"password": "..."}`, or `null` to remove it.
    Password,
    /// `POST /api/reboot`.
    Reboot,
    /// `POST /api/rollback/dismiss`: hide the last rollback in the status
    /// (automatic updates still skip that firmware).
    RollbackDismiss,
    /// `GET /api/owner-keys`: the owner's signing keys.
    OwnerKeys,
    /// `POST /api/owner-keys`: `{"add": {"id", "name"}}` (confirmed with the
    /// button) or `{"remove": slot}`.
    OwnerKeysSet,
    /// `GET /api/updates`: settings and state of the automatic updates.
    Updates,
    /// `POST /api/updates`: change the settings (JSON, absent fields stay).
    UpdatesSet,
    /// `POST /api/updates/check`: ask the server now.
    UpdatesCheck,
    /// `POST /api/updates/install`: install the offered update now.
    UpdatesInstall,
    /// `POST /update`: firmware upload.
    Update,
    /// `GET /api/values`: the decoded values (`?lang=de` for the texts).
    Values,
    /// `GET /api/library`: the device types the adapter offers (installed
    /// or downloadable).
    Library,
    /// `GET /api/definitions`: the installed device definitions.
    Definitions,
    /// `POST /api/definitions`: install a signed definition file (the body).
    DefinitionsUpload,
    /// `POST /api/definitions/download`: fetch definitions from the update
    /// server (`{"types": ["wolf/cha"]}`).
    DefinitionsDownload,
    /// `POST /api/definitions/remove`: remove one (`{"type": "wolf/cha"}`).
    DefinitionsRemove,
    /// `GET /api/devices`: which device type is at which address.
    Devices,
    /// `POST /api/devices`: set them (JSON array of `values::DeviceSetting`).
    DevicesSet,
    /// `GET /api/mqtt`: MQTT settings (without password) and state.
    Mqtt,
    /// `POST /api/mqtt`: change them (`mqtt::MqttSettingsUpdate`).
    MqttSet,
    /// `GET /ws` with upgrade: WebSocket API, with the client's key.
    WebSocket(&'a str),
    /// `GET /ws` without upgrade.
    UpgradeRequired,
    NotFound,
}

impl Route<'_> {
    /// Whether the route changes something and needs the password (if set).
    pub fn needs_password(&self) -> bool {
        matches!(
            self,
            Self::Config
                | Self::Wifi
                | Self::WifiForget
                | Self::FactoryReset
                | Self::Password
                | Self::Reboot
                | Self::RollbackDismiss
                | Self::OwnerKeysSet
                | Self::UpdatesSet
                | Self::UpdatesCheck
                | Self::UpdatesInstall
                | Self::Update
                | Self::DevicesSet
                | Self::DefinitionsUpload
                | Self::DefinitionsDownload
                | Self::DefinitionsRemove
                | Self::Mqtt
                | Self::MqttSet
        )
    }
}

pub fn route<'a>(request: &Request<'a>) -> Route<'a> {
    match (request.method, request.path) {
        ("GET", "/ws") => request
            .ws_key
            .map_or(Route::UpgradeRequired, Route::WebSocket),
        ("GET", "/status") => Route::StatusText,
        ("GET", "/api/status") => Route::Status,
        ("GET", "/api/log") => Route::Log,
        ("POST", "/api/login") => Route::Login,
        ("GET", "/api/login/challenge") => Route::LoginChallenge,
        ("POST", "/api/login/button") => Route::ButtonLogin,
        ("POST", "/api/logout") => Route::Logout,
        ("POST", "/api/config") => Route::Config,
        ("POST", "/api/wifi") => Route::Wifi,
        ("POST", "/api/wifi/forget") => Route::WifiForget,
        ("POST", "/api/factory-reset") => Route::FactoryReset,
        ("POST", "/api/password") => Route::Password,
        ("POST", "/api/reboot") => Route::Reboot,
        ("POST", "/api/rollback/dismiss") => Route::RollbackDismiss,
        ("GET", "/api/owner-keys") => Route::OwnerKeys,
        ("POST", "/api/owner-keys") => Route::OwnerKeysSet,
        ("GET", "/api/updates") => Route::Updates,
        ("POST", "/api/updates") => Route::UpdatesSet,
        ("POST", "/api/updates/check") => Route::UpdatesCheck,
        ("POST", "/api/updates/install") => Route::UpdatesInstall,
        ("POST", "/update") => Route::Update,
        ("GET", "/api/values") => Route::Values,
        ("GET", "/api/library") => Route::Library,
        ("GET", "/api/definitions") => Route::Definitions,
        ("POST", "/api/definitions") => Route::DefinitionsUpload,
        ("POST", "/api/definitions/download") => Route::DefinitionsDownload,
        ("POST", "/api/definitions/remove") => Route::DefinitionsRemove,
        ("GET", "/api/devices") => Route::Devices,
        ("POST", "/api/devices") => Route::DevicesSet,
        ("GET", "/api/mqtt") => Route::Mqtt,
        ("POST", "/api/mqtt") => Route::MqttSet,
        ("GET", path) if !path.starts_with("/api/") => {
            Route::File(path.strip_prefix('/').unwrap_or(path))
        }
        _ => Route::NotFound,
    }
}

/// Head of a response with a known body length.
pub fn response_head(status: &str, content_type: &str, content_length: usize) -> String {
    response_head_with(status, content_type, content_length, "")
}

/// [`response_head`] with `extra` header lines (each ending in `\r\n`).
pub fn response_head_with(
    status: &str,
    content_type: &str,
    content_length: usize,
    extra: &str,
) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {content_length}\r\n{extra}Connection: close\r\n\r\n"
    )
}

/// `Sec-WebSocket-Accept` for a `Sec-WebSocket-Key` (RFC 6455, 4.2.2).
pub fn ws_accept_key(key: &str) -> String {
    let mut sha1 = sha1_smol::Sha1::new();
    sha1.update(key.trim().as_bytes());
    sha1.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let mut out = [0u8; 28];
    let len = base64::engine::general_purpose::STANDARD
        .encode_slice(sha1.digest().bytes(), &mut out)
        .unwrap_or(0);
    String::from(core::str::from_utf8(&out[..len]).unwrap_or(""))
}

/// The `101 Switching Protocols` response completing a WebSocket upgrade.
pub fn ws_handshake_response(key: &str) -> String {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        ws_accept_key(key)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_head() {
        assert_eq!(parse(b"GET / HTTP/1.1\r\nHost: x\r\n"), None);
    }

    #[test]
    fn value_routes() {
        fn route_of(head: &[u8]) -> Route<'_> {
            route(&parse(head).unwrap())
        }
        assert_eq!(
            route_of(b"GET /api/values?lang=de HTTP/1.1\r\n\r\n"),
            Route::Values
        );
        assert_eq!(
            route_of(b"GET /api/library HTTP/1.1\r\n\r\n"),
            Route::Library
        );
        assert_eq!(
            route_of(b"GET /api/devices HTTP/1.1\r\n\r\n"),
            Route::Devices
        );
        let set = route_of(b"POST /api/devices HTTP/1.1\r\n\r\n");
        assert_eq!(set, Route::DevicesSet);
        assert!(set.needs_password());
        assert!(!Route::Values.needs_password());
        assert_eq!(
            route_of(b"GET /api/definitions HTTP/1.1\r\n\r\n"),
            Route::Definitions
        );
        assert!(!Route::Definitions.needs_password());
        for (head, r) in [
            (
                &b"POST /api/definitions HTTP/1.1\r\n\r\n"[..],
                Route::DefinitionsUpload,
            ),
            (
                b"POST /api/definitions/download HTTP/1.1\r\n\r\n",
                Route::DefinitionsDownload,
            ),
            (
                b"POST /api/definitions/remove HTTP/1.1\r\n\r\n",
                Route::DefinitionsRemove,
            ),
        ] {
            assert_eq!(route_of(head), r);
            assert!(r.needs_password());
        }
        assert_eq!(route_of(b"GET /api/mqtt HTTP/1.1\r\n\r\n"), Route::Mqtt);
        // the settings name the broker and user: password also for reading
        assert!(Route::Mqtt.needs_password());
        assert!(route_of(b"POST /api/mqtt HTTP/1.1\r\n\r\n").needs_password());
    }

    #[test]
    fn get_with_query() {
        let req = parse(b"GET /update?size=10&crc=42 HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        assert_eq!((req.method, req.path), ("GET", "/update"));
        assert_eq!(req.query_param("size"), Some("10"));
        assert_eq!(req.query_param("crc"), Some("42"));
        assert_eq!(req.query_param("other"), None);
        assert_eq!(req.content_length, None);
        assert!(req.body.is_empty());
        assert_eq!(route(&req), Route::File("update"));
    }

    #[test]
    fn post_with_partial_body() {
        let req = parse(b"POST /update HTTP/1.1\r\ncontent-LENGTH:  5 \r\n\r\nabc").unwrap();
        assert_eq!(req.content_length, Some(5));
        assert_eq!(req.body, b"abc");
        assert_eq!(route(&req), Route::Update);
    }

    #[test]
    fn websocket_upgrade() {
        let head = b"GET /ws HTTP/1.1\r\nUpgrade: WebSocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
        let req = parse(head).unwrap();
        assert_eq!(route(&req), Route::WebSocket("dGhlIHNhbXBsZSBub25jZQ=="));

        // key without upgrade header is not an upgrade
        let req = parse(b"GET /ws HTTP/1.1\r\nSec-WebSocket-Key: abc\r\n\r\n").unwrap();
        assert_eq!(route(&req), Route::UpgradeRequired);
    }

    #[test]
    fn routes() {
        let route_of = |head: &'static [u8]| route(&parse(head).unwrap());
        assert_eq!(route_of(b"GET / HTTP/1.1\r\n\r\n"), Route::File(""));
        assert_eq!(
            route_of(b"GET /assets/index-1a2b.js HTTP/1.1\r\n\r\n"),
            Route::File("assets/index-1a2b.js")
        );
        assert_eq!(route_of(b"GET /status HTTP/1.1\r\n\r\n"), Route::StatusText);
        assert_eq!(route_of(b"GET /api/status HTTP/1.1\r\n\r\n"), Route::Status);
        assert_eq!(route_of(b"GET /api/log HTTP/1.1\r\n\r\n"), Route::Log);
        assert_eq!(route_of(b"GET /api/nope HTTP/1.1\r\n\r\n"), Route::NotFound);
        assert_eq!(route_of(b"POST / HTTP/1.1\r\n\r\n"), Route::NotFound);
        assert_eq!(
            route_of(b"POST /api/wifi/forget HTTP/1.1\r\n\r\n"),
            Route::WifiForget
        );
        let reset = route_of(b"POST /api/factory-reset HTTP/1.1\r\n\r\n");
        assert_eq!(reset, Route::FactoryReset);
        assert!(reset.needs_password());
        let dismiss = route_of(b"POST /api/rollback/dismiss HTTP/1.1\r\n\r\n");
        assert_eq!(dismiss, Route::RollbackDismiss);
        assert!(dismiss.needs_password());
        let keys = route_of(b"GET /api/owner-keys HTTP/1.1\r\n\r\n");
        assert_eq!(keys, Route::OwnerKeys);
        assert!(!keys.needs_password());
        let set = route_of(b"POST /api/owner-keys HTTP/1.1\r\n\r\n");
        assert_eq!(set, Route::OwnerKeysSet);
        assert!(set.needs_password());
        for (req, route) in [
            (&b"GET /api/updates HTTP/1.1\r\n\r\n"[..], Route::Updates),
            (b"POST /api/updates HTTP/1.1\r\n\r\n", Route::UpdatesSet),
            (
                b"POST /api/updates/check HTTP/1.1\r\n\r\n",
                Route::UpdatesCheck,
            ),
            (
                b"POST /api/updates/install HTTP/1.1\r\n\r\n",
                Route::UpdatesInstall,
            ),
        ] {
            assert_eq!(route_of(req), route);
            assert_eq!(route.needs_password(), route != Route::Updates);
        }
        assert_eq!(
            route_of(b"GET /api/updates/check HTTP/1.1\r\n\r\n"),
            Route::NotFound
        );
        assert!(route_of(b"POST /update HTTP/1.1\r\n\r\n").needs_password());
        assert!(!route_of(b"GET /api/status HTTP/1.1\r\n\r\n").needs_password());
        assert!(!route_of(b"POST /api/login HTTP/1.1\r\n\r\n").needs_password());
    }

    #[test]
    fn authorization_header() {
        let req =
            parse(b"POST /api/reboot HTTP/1.1\r\nAuthorization: Basic OmFiYw==\r\n\r\n").unwrap();
        assert_eq!(req.authorization, Some("Basic OmFiYw=="));
        let req = parse(b"GET / HTTP/1.1\r\nCookie: oe_session=00\r\n\r\n").unwrap();
        assert_eq!(req.cookie, Some("oe_session=00"));
    }

    #[test]
    fn malformed() {
        assert_eq!(parse(b"\r\n\r\n"), None);
        assert_eq!(parse(b"GET\r\n\r\n"), None);
        assert_eq!(parse(b"\xff\xfe / HTTP/1.1\r\n\r\n"), None);
    }

    #[test]
    fn rfc6455_accept_key() {
        // example from RFC 6455, section 1.3
        assert_eq!(
            ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        let response = ws_handshake_response("dGhlIHNhbXBsZSBub25jZQ==");
        assert!(response.starts_with("HTTP/1.1 101 "));
        assert!(response.contains("\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));
        assert!(response.ends_with("\r\n\r\n"));
    }

    #[test]
    fn head() {
        assert_eq!(
            response_head("200 OK", "text/plain", 3),
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\nConnection: close\r\n\r\n"
        );
        assert_eq!(
            response_head_with("200 OK", "text/css", 3, "Content-Encoding: gzip\r\n"),
            "HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Length: 3\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n"
        );
    }
}
