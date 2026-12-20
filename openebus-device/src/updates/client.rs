//! The minimal HTTP/1.1 client of the updates: a `GET` that follows
//! redirects over a [`Network`] and hands the response to the caller. The
//! pure parts (request, response head, redirect targets) are in
//! [`crate::httpclient`].

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::future::Future;

use embassy_futures::select::{Either, select};
use embedded_io_async::{Read, Write};
use log::info;

use crate::hal::{Clock, Dial, NetError, Network, Tls};
use crate::httpclient::{self, Head, HeadError, MAX_HEAD, MAX_REDIRECTS, Target};
use crate::ota::OtaError;

/// How long a read or write of a connection may take (milliseconds); also
/// the idle timeout of the connection ([`Dial::idle_timeout_ms`]).
pub const IO_TIMEOUT_MS: u64 = 20_000;
/// Resolving, connecting and the TLS handshake may each take this long.
pub const CONNECT_TIMEOUT_MS: u64 = 15_000;

/// Why a check or download failed.
#[derive(Debug)]
pub enum Error {
    /// The server URL is invalid or not supported (https without TLS).
    Url(&'static str),
    /// The TLS handshake failed (the server must speak TLS 1.3).
    Tls,
    /// More than [`MAX_REDIRECTS`] redirects.
    TooManyRedirects,
    Dns,
    Connect,
    Timeout,
    Io,
    /// The response head is unusable.
    Head(HeadError),
    /// The response head is larger than [`MAX_HEAD`].
    HeadTooLarge,
    /// The body is larger than allowed or than announced.
    BodySize,
    /// The connection ended before the whole body arrived.
    Truncated,
    Manifest(String),
    /// The server's manifest is refused (wrong board/channel, ...).
    Refused(&'static str),
    Image(OtaError),
    /// Flash or OTA data could not be opened.
    Flash,
}

impl Error {
    pub fn message(&self) -> String {
        match self {
            Self::Url(m) => (*m).into(),
            Self::Tls => "TLS handshake failed (the server must support TLS 1.3)".into(),
            Self::TooManyRedirects => "too many redirects".into(),
            Self::Dns => "server name not found".into(),
            Self::Connect => "could not connect to the server".into(),
            Self::Timeout => "the server did not answer in time".into(),
            Self::Io => "connection to the server failed".into(),
            Self::Head(h) => h.message(),
            Self::HeadTooLarge => "server response head too large".into(),
            Self::BodySize => "server response has an unexpected size".into(),
            Self::Truncated => "download ended early".into(),
            Self::Manifest(m) => m.clone(),
            Self::Refused(m) => (*m).into(),
            Self::Image(e) => e.message().into(),
            Self::Flash => "could not open the update slot".into(),
        }
    }
}

impl From<NetError> for Error {
    fn from(e: NetError) -> Self {
        match e {
            NetError::Unsupported(m) => Self::Url(m),
            // never asked for (the updater does not verify the server)
            NetError::Tls | NetError::Certificate => Self::Tls,
            NetError::Dns => Self::Dns,
            NetError::Connect => Self::Connect,
            NetError::Timeout => Self::Timeout,
        }
    }
}

/// `fut`, or `Err(())` if it takes longer than `ms` on the clock.
pub(crate) async fn with_timeout<T>(
    hal: &impl Clock,
    ms: u64,
    fut: impl Future<Output = T>,
) -> Result<T, ()> {
    match select(fut, hal.sleep_ms(ms)).await {
        Either::First(v) => Ok(v),
        Either::Second(()) => Err(()),
    }
}

/// A response whose head is parsed; the body is read with [`Response::read`].
pub struct Response<'h, H, S> {
    hal: &'h H,
    io: S,
    /// The head's buffer, holding the first body bytes from `pos` to `end`.
    buf: Vec<u8>,
    pos: usize,
    end: usize,
    remaining: u64,
    pub head: httpclient::ResponseHead,
}

impl<H: Clock, S: Read + Write> Response<'_, H, S> {
    /// The next body bytes; `Ok(0)` at the end of the body.
    pub async fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        if self.remaining == 0 || out.is_empty() {
            return Ok(0);
        }
        let want = out.len().min(self.remaining as usize);
        let n = if self.pos < self.end {
            let n = want.min(self.end - self.pos);
            out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
            self.pos += n;
            n
        } else {
            match with_timeout(self.hal, IO_TIMEOUT_MS, self.io.read(&mut out[..want])).await {
                Err(()) => return Err(Error::Timeout),
                Ok(Err(_)) => return Err(Error::Io),
                Ok(Ok(0)) => return Err(Error::Truncated),
                Ok(Ok(n)) => n,
            }
        };
        self.remaining -= n as u64;
        Ok(n)
    }

    /// The whole body (at most `max` bytes).
    pub async fn body(&mut self, max: u64) -> Result<Vec<u8>, Error> {
        if self.head.content_length > max {
            return Err(Error::BodySize);
        }
        let mut body = vec![0u8; self.head.content_length as usize];
        let mut len = 0;
        while len < body.len() {
            len += self.read(&mut body[len..]).await?;
        }
        Ok(body)
    }
}

/// `GET target` on the server, following up to [`MAX_REDIRECTS`] redirects
/// (http and https both; the signature protects the image), and runs `f` on
/// the response (a 200 with a `Content-Length`; anything else is an error).
/// `f` runs inside because the response borrows the network. `on_date` gets
/// the `Date` header of the response (Unix seconds), if it has a valid one.
pub async fn get<H: Clock, N: Network, T>(
    hal: &H,
    net: &mut N,
    user_agent: &str,
    mut target: Target,
    on_date: impl FnOnce(u64),
    f: impl AsyncFnOnce(&mut Response<'_, H, N::Stream<'_>>) -> Result<T, Error>,
) -> Result<T, Error> {
    for hop in 0..=MAX_REDIRECTS {
        let dial = Dial {
            host: &target.host,
            port: target.port,
            // no certificate verification: the image signature is what
            // authenticates the update
            tls: if target.https {
                Tls::Unverified
            } else {
                Tls::Off
            },
            connect_timeout_ms: CONNECT_TIMEOUT_MS,
            idle_timeout_ms: IO_TIMEOUT_MS,
        };
        let mut io = net.connect(dial).await?;
        let request = httpclient::get_request(&target.host_header(), &target.path, user_agent);
        let sent = with_timeout(hal, IO_TIMEOUT_MS, async {
            io.write_all(request.as_bytes()).await?;
            io.flush().await
        })
        .await;
        match sent {
            Err(()) => return Err(Error::Timeout),
            Ok(Err(_)) => return Err(Error::Io),
            Ok(Ok(())) => {}
        }
        let mut buf = vec![0u8; MAX_HEAD];
        let mut end = 0;
        let head = loop {
            if end == buf.len() {
                return Err(Error::HeadTooLarge);
            }
            match with_timeout(hal, IO_TIMEOUT_MS, io.read(&mut buf[end..])).await {
                Err(()) => return Err(Error::Timeout),
                Ok(Err(_) | Ok(0)) => return Err(Error::Io),
                Ok(Ok(n)) => end += n,
            }
            match httpclient::parse_response_head(&buf[..end]) {
                Ok(Some(head)) => break head,
                Ok(None) => {}
                Err(e) => return Err(Error::Head(e)),
            }
        };
        let head = match head {
            Head::Ok(head) => head,
            Head::Redirect { status, location } => {
                drop(io);
                if hop == MAX_REDIRECTS {
                    return Err(Error::TooManyRedirects);
                }
                let next = target
                    .follow(&location)
                    .ok_or(Error::Head(HeadError::Redirect(status)))?;
                info!(
                    "updates: HTTP {status}, redirected to {}://{}{}",
                    if next.https { "https" } else { "http" },
                    next.host_header(),
                    next.path.split('?').next().unwrap_or("")
                );
                target = next;
                continue;
            }
        };
        if let Some(date) = head.date {
            on_date(date);
        }
        // body bytes beyond the announced length are ignored
        let end = end.min(head.head_len + head.content_length as usize);
        let mut response = Response {
            hal,
            io,
            buf,
            pos: head.head_len,
            end,
            remaining: head.content_length,
            head,
        };
        return f(&mut response).await;
    }
    Err(Error::TooManyRedirects)
}
