//! [`MemConn`]: a connection in memory, and the requests and replies of
//! [`TestDevice::request`](super::TestDevice::request).

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
use core::convert::Infallible;
use core::future::poll_fn;
use core::task::{Poll, Waker};

use embedded_io_async::{ErrorType, Read, Write};

use crate::server::Connection;

#[derive(Default)]
struct State {
    /// What the peer sent and the server has not read yet.
    input: VecDeque<u8>,
    /// What the server wrote.
    output: Vec<u8>,
    /// The peer sends nothing more: reads end once `input` is empty.
    eof: bool,
    /// The server closed the connection.
    closed: bool,
    waker: Option<Waker>,
}

/// A [`Connection`] in memory. Clones share the bytes: the server holds
/// one, the test the other ([`Self::send`], [`Self::output`]).
#[derive(Clone, Default)]
pub struct MemConn(Rc<RefCell<State>>);

impl MemConn {
    /// A connection whose peer has sent `input` and nothing more.
    pub fn with_input(input: &[u8]) -> Self {
        let conn = Self::default();
        {
            let mut st = conn.0.borrow_mut();
            st.input.extend(input);
            st.eof = true;
        }
        conn
    }

    /// A connection whose peer may still send ([`Self::send`]): reads wait.
    pub fn open() -> Self {
        Self::default()
    }

    /// The peer sends `bytes`.
    pub fn send(&self, bytes: &[u8]) {
        let mut st = self.0.borrow_mut();
        st.input.extend(bytes);
        if let Some(w) = st.waker.take() {
            w.wake();
        }
    }

    /// The peer closes its side.
    pub fn hang_up(&self) {
        let mut st = self.0.borrow_mut();
        st.eof = true;
        if let Some(w) = st.waker.take() {
            w.wake();
        }
    }

    /// Everything the server wrote so far (not consumed).
    pub fn output(&self) -> Vec<u8> {
        self.0.borrow().output.clone()
    }

    /// Takes what the server wrote so far.
    pub fn take_output(&self) -> Vec<u8> {
        core::mem::take(&mut self.0.borrow_mut().output)
    }

    /// The server closed the connection.
    pub fn closed(&self) -> bool {
        self.0.borrow().closed
    }

    fn poll_read(&self, buf: &mut [u8], waker: &Waker) -> Poll<usize> {
        let mut st = self.0.borrow_mut();
        if st.input.is_empty() {
            if st.eof || st.closed {
                return Poll::Ready(0);
            }
            st.waker = Some(waker.clone());
            return Poll::Pending;
        }
        let n = buf.len().min(st.input.len());
        for slot in &mut buf[..n] {
            *slot = st.input.pop_front().unwrap_or(0);
        }
        Poll::Ready(n)
    }
}

impl ErrorType for MemConn {
    type Error = Infallible;
}

impl Read for MemConn {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
        Ok(poll_fn(|cx| self.poll_read(buf, cx.waker())).await)
    }
}

impl Write for MemConn {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        self.0.borrow_mut().output.extend_from_slice(buf);
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Connection for MemConn {
    fn set_keep_alive(&mut self, _secs: Option<u64>) {}

    fn set_timeout(&mut self, _secs: Option<u64>) {}

    fn peer(&self) -> impl core::fmt::Debug {
        "test"
    }

    async fn readable(&mut self) {
        poll_fn(|cx| {
            let mut st = self.0.borrow_mut();
            if !st.input.is_empty() || st.eof || st.closed {
                Poll::Ready(())
            } else {
                st.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }

    fn is_open(&self) -> bool {
        let st = self.0.borrow();
        !st.closed && !(st.eof && st.input.is_empty())
    }

    async fn read_until(
        &mut self,
        buf: &mut [u8],
        _deadline_ms: u64,
    ) -> Option<Result<usize, Infallible>> {
        Some(self.read(buf).await)
    }

    async fn close(&mut self) {
        self.0.borrow_mut().closed = true;
    }
}

/// The `Authorization` header value of HTTP Basic with this password.
pub fn basic_header(password: &str) -> String {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD
        .encode(alloc::format!("admin:{password}").as_bytes());
    alloc::format!("Basic {encoded}")
}

/// The `Cookie` header value of session `id`.
pub fn cookie(id: &crate::session::Id) -> String {
    alloc::format!("{}={}", crate::session::COOKIE, openebus_api::auth::hex(id))
}

/// An HTTP request for [`TestDevice::request`](super::TestDevice::request).
#[derive(Debug, Clone)]
pub struct Request {
    method: &'static str,
    path: String,
    body: Option<String>,
    headers: Vec<(String, String)>,
}

impl Request {
    pub fn get(path: &str) -> Self {
        Self {
            method: "GET",
            path: path.to_string(),
            body: None,
            headers: Vec::new(),
        }
    }

    /// A `POST` with a JSON body.
    pub fn post(path: &str, json: &str) -> Self {
        Self {
            method: "POST",
            body: Some(json.to_string()),
            ..Self::get(path)
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// HTTP Basic with this password.
    pub fn basic(self, password: &str) -> Self {
        self.header("Authorization", &basic_header(password))
    }

    /// The session cookie of `id`.
    pub fn session(self, id: &crate::session::Id) -> Self {
        self.header("Cookie", &cookie(id))
    }

    pub(super) fn to_bytes(&self) -> Vec<u8> {
        let mut text = alloc::format!("{} {} HTTP/1.1\r\nHost: test\r\n", self.method, self.path);
        for (name, value) in &self.headers {
            text.push_str(&alloc::format!("{name}: {value}\r\n"));
        }
        match &self.body {
            Some(body) => text.push_str(&alloc::format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )),
            None => text.push_str("\r\n"),
        }
        text.into_bytes()
    }
}

/// What the server answered.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    /// The status line and headers.
    pub head: String,
    pub body: Vec<u8>,
}

impl Reply {
    pub(super) fn parse(bytes: &[u8]) -> Self {
        let end = bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map_or(bytes.len(), |p| p + 4);
        let head = String::from_utf8_lossy(&bytes[..end]).into_owned();
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        Self {
            status,
            head,
            body: bytes[end..].to_vec(),
        }
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body as JSON.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!("the body is not JSON ({e}): {}", self.text());
        })
    }

    /// The value of the session cookie the reply sets, as it must be sent
    /// back (`name=value`).
    pub fn set_cookie(&self) -> Option<String> {
        self.head
            .lines()
            .find_map(|l| l.strip_prefix("Set-Cookie: "))
            .and_then(|c| c.split(';').next())
            .map(String::from)
    }
}
