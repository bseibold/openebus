//! The pure part of the minimal HTTP/1.1 client used for updates: building
//! the request and parsing the response head. The transport (TCP, later TLS)
//! and the I/O are in `firmware/src/updates.rs`.

use alloc::format;
use alloc::string::String;

use crate::updates::parse_http_date;

/// Largest response head accepted.
pub const MAX_HEAD: usize = 2048;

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
    /// 3xx: redirects are not followed.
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
            Self::Redirect(s) => format!("server redirects (HTTP {s}), not supported"),
            Self::Chunked => "chunked transfer encoding is not supported".into(),
            Self::ContentEncoding => "compressed response is not supported".into(),
            Self::NoLength => "response has no Content-Length".into(),
        }
    }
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
pub fn parse_response_head(buf: &[u8]) -> Result<Option<ResponseHead>, HeadError> {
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
    match status {
        200 => {}
        300..=399 => return Err(HeadError::Redirect(status)),
        s => return Err(HeadError::Status(s)),
    }
    let mut content_length = None;
    let mut date = None;
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        let (name, value) = (name.trim(), value.trim());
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
    Ok(Some(ResponseHead {
        content_length: content_length.ok_or(HeadError::NoLength)?,
        date,
        head_len: end + 4,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let h = parse_response_head(head).unwrap().unwrap();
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
        let h =
            parse_response_head(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nDATE: nonsense\r\n\r\n")
                .unwrap()
                .unwrap();
        assert_eq!((h.content_length, h.date), (5, None));
    }

    #[test]
    fn refusals() {
        let err = |b: &[u8]| parse_response_head(b).unwrap_err();
        assert_eq!(
            err(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"),
            HeadError::Status(404)
        );
        assert_eq!(
            err(b"HTTP/1.1 301 Moved\r\nLocation: /x\r\n\r\n"),
            HeadError::Redirect(301)
        );
        assert_eq!(err(b"HTTP/1.1 302 Found\r\n\r\n"), HeadError::Redirect(302));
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
}
