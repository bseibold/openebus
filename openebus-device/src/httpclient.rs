//! The pure part of the minimal HTTP/1.1 client used for updates: building
//! the request, parsing the response head and resolving redirects. The
//! transport (TCP, TLS) and the I/O are in `firmware/src/updates.rs`.

use alloc::format;
use alloc::string::{String, ToString};

use crate::updates::parse_http_date;

/// Largest response head accepted.
pub const MAX_HEAD: usize = 6144;

/// `GET <path>` with `Host`, closing the connection after the response.
pub fn get_request(host: &str, path: &str, user_agent: &str) -> String {
    format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {user_agent}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
    )
}

/// Why a response cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadError {
    /// Not an HTTP/1.x status line.
    BadStatusLine,
    /// Status other than 200.
    Status(u16),
    /// 3xx without a usable `Location`.
    Redirect(u16),
    /// `Transfer-Encoding: chunked` is not supported.
    Chunked,
    /// A `Content-Encoding` other than identity.
    ContentEncoding,
    /// No (or an unparsable) `Content-Length`.
    NoLength,
}

impl HeadError {
    pub fn message(&self) -> String {
        match self {
            Self::BadStatusLine => "server did not answer with HTTP".into(),
            Self::Status(404) => "not found on the server (HTTP 404)".into(),
            Self::Status(s) => format!("server answered HTTP {s}"),
            Self::Redirect(s) => format!("server redirects (HTTP {s}) without a usable Location"),
            Self::Chunked => "chunked transfer encoding is not supported".into(),
            Self::ContentEncoding => "compressed response is not supported".into(),
            Self::NoLength => "response has no Content-Length".into(),
        }
    }
}

/// Redirects followed per request.
pub const MAX_REDIRECTS: usize = 3;

/// A parsed response head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// 200 with a body.
    Ok(ResponseHead),
    /// 301, 302, 303, 307 or 308 with a `Location` (not resolved yet).
    Redirect { status: u16, location: String },
}

/// A 200 response: its length and `Date`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseHead {
    pub content_length: u64,
    /// Unix seconds from the `Date` header, if there is a valid one.
    pub date: Option<u64>,
    /// Bytes of the head including the empty line; the body starts here.
    pub head_len: usize,
}

/// Parses the head once `buf` holds all of it: `Ok(None)` if the empty line
/// has not arrived yet.
pub fn parse_response_head(buf: &[u8]) -> Result<Option<Head>, HeadError> {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(None);
    };
    let head = core::str::from_utf8(&buf[..end]).map_err(|_| HeadError::BadStatusLine)?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or(HeadError::BadStatusLine)?;
    let mut parts = status_line.splitn(3, ' ');
    if !parts.next().is_some_and(|v| v.starts_with("HTTP/1.")) {
        return Err(HeadError::BadStatusLine);
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(HeadError::BadStatusLine)?;
    let redirect = match status {
        200 => false,
        301 | 302 | 303 | 307 | 308 => true,
        300..=399 => return Err(HeadError::Redirect(status)),
        s => return Err(HeadError::Status(s)),
    };
    let mut content_length = None;
    let mut date = None;
    let mut location = None;
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        let (name, value) = (name.trim(), value.trim());
        if redirect {
            if name.eq_ignore_ascii_case("location") {
                location = Some(value);
            } else if name.eq_ignore_ascii_case("date") {
                date = parse_http_date(value);
            }
            continue;
        }
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.parse::<u64>().map_err(|_| HeadError::NoLength)?);
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && !value.eq_ignore_ascii_case("identity")
        {
            return Err(HeadError::Chunked);
        } else if name.eq_ignore_ascii_case("content-encoding")
            && !value.eq_ignore_ascii_case("identity")
        {
            return Err(HeadError::ContentEncoding);
        } else if name.eq_ignore_ascii_case("date") {
            date = parse_http_date(value);
        }
    }
    if redirect {
        return match location {
            Some(l) if !l.is_empty() => Ok(Some(Head::Redirect {
                status,
                location: l.to_string(),
            })),
            _ => Err(HeadError::Redirect(status)),
        };
    }
    Ok(Some(Head::Ok(ResponseHead {
        content_length: content_length.ok_or(HeadError::NoLength)?,
        date,
        head_len: end + 4,
    })))
}

/// Where a request goes: scheme, host, port and the request target (path
/// and query).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Target {
    /// Value of the `Host` header.
    pub fn host_header(&self) -> String {
        if self.port == if self.https { 443 } else { 80 } {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Where `location` (from a redirect response) leads, starting from
    /// `self`: an absolute `http(s)://` URL, a `//host/...` one, an absolute
    /// path or a path relative to this one. `None` if it is unusable.
    pub fn follow(&self, location: &str) -> Option<Target> {
        let location = location.split('#').next()?;
        if location.is_empty() || !location.bytes().all(|b| (0x21..0x7f).contains(&b)) {
            return None;
        }
        let lower = location.get(..8).map(str::to_ascii_lowercase);
        let (https, rest) = if lower.as_deref() == Some("https://") {
            (true, &location[8..])
        } else if lower.as_deref().is_some_and(|l| l.starts_with("http://")) {
            (false, &location[7..])
        } else if let Some(rest) = location.strip_prefix("//") {
            (self.https, rest)
        } else if location.starts_with('/') {
            return Some(Target {
                path: location.to_string(),
                ..self.clone()
            });
        } else if location.contains("://") || location.starts_with('?') {
            return None;
        } else {
            let dir = &self.path[..self.path.split('?').next()?.rfind('/')? + 1];
            return Some(Target {
                path: format!("{dir}{location}"),
                ..self.clone()
            });
        };
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => {
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (host, port.parse::<u16>().ok().filter(|p| *p != 0)?)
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
            return None;
        }
        let path = if path.is_empty() {
            "/".to_string()
        } else if path.starts_with('?') {
            format!("/{path}")
        } else {
            path.to_string()
        };
        Some(Target {
            https,
            host: host.to_string(),
            port,
            path,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(r: Result<Option<Head>, HeadError>) -> ResponseHead {
        match r.unwrap().unwrap() {
            Head::Ok(h) => h,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn request() {
        let r = get_request("h:8000", "/a/b.json", "openebus/0.1");
        assert!(r.starts_with("GET /a/b.json HTTP/1.1\r\nHost: h:8000\r\n"));
        assert!(r.ends_with("Connection: close\r\n\r\n"));
        assert!(r.contains("User-Agent: openebus/0.1\r\n"));
    }

    #[test]
    fn python_http_server_head() {
        let head = b"HTTP/1.0 200 OK\r\nServer: SimpleHTTP/0.6 Python/3.12.3\r\nDate: Sat, 28 Nov 2026 10:30:00 GMT\r\nContent-type: application/json\r\nContent-Length: 12\r\nLast-Modified: Sat, 28 Nov 2026 10:00:00 GMT\r\n\r\n{\"a\":1}";
        let h = ok(parse_response_head(head));
        assert_eq!(h.content_length, 12);
        assert_eq!(h.date, Some(1_795_861_800));
        assert_eq!(&head[h.head_len..], b"{\"a\":1}");
    }

    #[test]
    fn incomplete_head() {
        assert_eq!(
            parse_response_head(b"HTTP/1.1 200 OK\r\nContent-Le"),
            Ok(None)
        );
        assert_eq!(parse_response_head(b""), Ok(None));
    }

    #[test]
    fn header_names_are_case_insensitive() {
        let h = ok(parse_response_head(
            b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nDATE: nonsense\r\n\r\n",
        ));
        assert_eq!((h.content_length, h.date), (5, None));
    }

    #[test]
    fn refusals() {
        let err = |b: &[u8]| parse_response_head(b).unwrap_err();
        assert_eq!(
            err(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"),
            HeadError::Status(404)
        );
        assert_eq!(err(b"HTTP/1.1 302 Found\r\n\r\n"), HeadError::Redirect(302));
        assert_eq!(
            err(b"HTTP/1.1 302 Found\r\nLocation: \r\n\r\n"),
            HeadError::Redirect(302)
        );
        assert_eq!(
            err(b"HTTP/1.1 300 Multiple\r\nLocation: /x\r\n\r\n"),
            HeadError::Redirect(300)
        );
        assert_eq!(
            err(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"),
            HeadError::Chunked
        );
        assert_eq!(err(b"HTTP/1.1 200 OK\r\n\r\n"), HeadError::NoLength);
        assert_eq!(
            err(b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n"),
            HeadError::NoLength
        );
        assert_eq!(
            err(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Encoding: gzip\r\n\r\n"),
            HeadError::ContentEncoding
        );
        assert_eq!(err(b"SSH-2.0-OpenSSH\r\n\r\n"), HeadError::BadStatusLine);
        assert_eq!(err(b"HTTP/1.1 abc\r\n\r\n"), HeadError::BadStatusLine);
        assert_eq!(err(b"\xff\xfe\r\n\r\n"), HeadError::BadStatusLine);
        assert!(HeadError::Status(500).message().contains("500"));
    }

    #[test]
    fn redirect_heads() {
        for status in [301, 302, 303, 307, 308] {
            let head = format!(
                "HTTP/1.1 {status} X\r\nlocation: https://h.org/a?b=c\r\nContent-Length: 0\r\nDate: Sat, 28 Nov 2026 10:30:00 GMT\r\n\r\n"
            );
            assert_eq!(
                parse_response_head(head.as_bytes()).unwrap().unwrap(),
                Head::Redirect {
                    status,
                    location: "https://h.org/a?b=c".into()
                }
            );
        }
    }

    fn t(https: bool, host: &str, port: u16, path: &str) -> Target {
        Target {
            https,
            host: host.into(),
            port,
            path: path.into(),
        }
    }

    #[test]
    fn locations() {
        let base = t(true, "a.org", 443, "/x/y/z.bin?q=1");
        // absolute, either scheme, with a port and a query
        assert_eq!(
            base.follow("http://b.org:8080/p/q?r=s#frag"),
            Some(t(false, "b.org", 8080, "/p/q?r=s"))
        );
        assert_eq!(
            base.follow("HTTPS://B.org/p"),
            Some(t(true, "B.org", 443, "/p"))
        );
        assert_eq!(
            base.follow("http://b.org"),
            Some(t(false, "b.org", 80, "/"))
        );
        assert_eq!(
            base.follow("http://b.org?x=1"),
            Some(t(false, "b.org", 80, "/?x=1"))
        );
        // scheme-relative, absolute path, relative path
        assert_eq!(base.follow("//c.org/f"), Some(t(true, "c.org", 443, "/f")));
        assert_eq!(base.follow("/f/g"), Some(t(true, "a.org", 443, "/f/g")));
        assert_eq!(
            base.follow("n.bin"),
            Some(t(true, "a.org", 443, "/x/y/n.bin"))
        );
        assert_eq!(
            t(false, "a.org", 81, "/p").follow("n?k=v"),
            Some(t(false, "a.org", 81, "/n?k=v"))
        );
        // unusable
        for bad in [
            "",
            "#x",
            "ftp://b.org/",
            "http://",
            "http://b.org:0/",
            "http://b.org:x/",
            "http://b org/",
            "http://-b.org/",
            "/a b",
            "/a\r\nHost: x",
            "?q=1",
            "mailto://x",
        ] {
            assert_eq!(base.follow(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn target_host_header() {
        assert_eq!(t(true, "a.org", 443, "/").host_header(), "a.org");
        assert_eq!(t(true, "a.org", 80, "/").host_header(), "a.org:80");
        assert_eq!(t(false, "a.org", 80, "/").host_header(), "a.org");
        assert_eq!(t(false, "a.org", 8000, "/").host_header(), "a.org:8000");
    }
}
