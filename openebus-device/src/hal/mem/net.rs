//! The network and the OTA slot in RAM: [`MemNet`] serves canned HTTP
//! responses, [`MemSlot`] is the inactive app slot (as [`OtaSink`]).

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::convert::Infallible;

use embedded_io_async::{ErrorType, Read, Write};
use openebus_image::sector::crc32;

use crate::hal::{NetError, Network};
use crate::ota::{OtaParams, OtaSink};

/// One request a [`MemNet`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub host: String,
    pub port: u16,
    pub https: bool,
    pub path: String,
}

#[derive(Default)]
struct NetInner {
    /// Request path and the whole answer (head and body), as sent.
    routes: RefCell<Vec<(String, Vec<u8>)>>,
    requests: RefCell<Vec<Request>>,
    fail: Cell<Option<NetError>>,
}

/// A [`Network`] that answers `GET`s with canned responses and records what
/// was asked. A clone shares everything with the original. Without a route
/// the answer is `404`. Responses arrive in pieces of at most
/// [`Self::PIECE`] bytes, as from a socket.
#[derive(Clone, Default)]
pub struct MemNet(Rc<NetInner>);

impl MemNet {
    /// Longest piece a read returns.
    pub const PIECE: usize = 700;

    pub fn new() -> Self {
        Self::default()
    }

    /// Answers `path` with `response` (head and body, bytes as sent).
    pub fn route(&self, path: &str, response: Vec<u8>) {
        let mut routes = self.0.routes.borrow_mut();
        routes.retain(|(p, _)| p != path);
        routes.push((path.to_string(), response));
    }

    /// Answers `path` with `200` and `body`.
    pub fn serve(&self, path: &str, body: &[u8]) {
        self.route(path, ok(body));
    }

    /// Answers `path` with a redirect to `location`.
    pub fn redirect(&self, path: &str, location: &str) {
        self.route(
            path,
            alloc::format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n"
            )
            .into_bytes(),
        );
    }

    /// Connections fail with `error` (`None`: they work again).
    pub fn fail_connect(&self, error: Option<NetError>) {
        self.0.fail.set(error);
    }

    /// The requests so far.
    pub fn requests(&self) -> Vec<Request> {
        self.0.requests.borrow().clone()
    }

    /// The paths asked for so far.
    pub fn paths(&self) -> Vec<String> {
        self.0
            .requests
            .borrow()
            .iter()
            .map(|r| r.path.clone())
            .collect()
    }
}

/// A `200` response with `body`.
pub fn ok(body: &[u8]) -> Vec<u8> {
    let mut v = alloc::format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    v.extend_from_slice(body);
    v
}

impl Network for MemNet {
    type Stream<'a> = MemStream;

    async fn connect(&mut self, host: &str, port: u16, https: bool) -> Result<MemStream, NetError> {
        if let Some(e) = self.0.fail.get() {
            return Err(e);
        }
        Ok(MemStream {
            net: self.0.clone(),
            host: host.to_string(),
            port,
            https,
            request: Vec::new(),
            response: VecDeque::new(),
        })
    }
}

/// A connection of the [`MemNet`].
pub struct MemStream {
    net: Rc<NetInner>,
    host: String,
    port: u16,
    https: bool,
    request: Vec<u8>,
    response: VecDeque<u8>,
}

impl ErrorType for MemStream {
    type Error = Infallible;
}

impl Write for MemStream {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        self.request.extend_from_slice(buf);
        if self.response.is_empty() && self.request.windows(4).any(|w| w == b"\r\n\r\n") {
            let text = String::from_utf8_lossy(&self.request).into_owned();
            let path = text
                .lines()
                .next()
                .and_then(|l| l.split(' ').nth(1))
                .unwrap_or("")
                .to_string();
            self.net.requests.borrow_mut().push(Request {
                host: self.host.clone(),
                port: self.port,
                https: self.https,
                path: path.clone(),
            });
            let answer = self
                .net
                .routes
                .borrow()
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, r)| r.clone())
                .unwrap_or_else(|| b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec());
            self.response.extend(answer);
        }
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Read for MemStream {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
        let n = buf.len().min(self.response.len()).min(MemNet::PIECE);
        for slot in &mut buf[..n] {
            *slot = self.response.pop_front().unwrap_or(0);
        }
        Ok(n)
    }
}

/// The inactive app slot in RAM: what an update wrote and activated
/// survives a "reboot" (the test or the simulator keeps the `Rc`).
pub struct MemSlot {
    /// Size of the slot (the image must fit).
    pub size: u32,
    /// Opening a sink fails.
    pub fail_open: Cell<bool>,
    activated: RefCell<Option<Vec<u8>>>,
}

impl MemSlot {
    pub fn new(size: u32) -> Rc<Self> {
        Rc::new(Self {
            size,
            fail_open: Cell::new(false),
            activated: RefCell::new(None),
        })
    }

    /// A sink writing to the slot; `None` if [`Self::fail_open`] is set.
    pub fn open(self: &Rc<Self>) -> Option<MemSink> {
        (!self.fail_open.get()).then(|| MemSink {
            slot: self.clone(),
            size: 0,
            crc: 0,
            data: Vec::new(),
        })
    }

    /// The image activated for the next boot, if any.
    pub fn activated(&self) -> Option<Vec<u8>> {
        self.activated.borrow().clone()
    }

    /// Takes the activated image (the next boot runs it).
    pub fn take_activated(&self) -> Option<Vec<u8>> {
        self.activated.borrow_mut().take()
    }
}

/// Writes into a [`MemSlot`]; complete when `size` bytes arrived with the
/// announced CRC (as the flash writer of the device).
pub struct MemSink {
    slot: Rc<MemSlot>,
    size: usize,
    crc: u32,
    data: Vec<u8>,
}

impl OtaSink for MemSink {
    type Error = &'static str;

    fn begin(&mut self, params: OtaParams) -> Result<(), &'static str> {
        if params.size > self.slot.size {
            return Err("image larger than the slot");
        }
        self.size = params.size as usize;
        self.crc = params.crc;
        self.data = Vec::with_capacity(self.size);
        Ok(())
    }

    fn write(&mut self, chunk: &[u8]) -> Result<bool, &'static str> {
        if self.data.len() + chunk.len() > self.size {
            return Err("more data than announced");
        }
        self.data.extend_from_slice(chunk);
        if self.data.len() < self.size {
            return Ok(false);
        }
        if crc32(&self.data) != self.crc {
            return Err("CRC mismatch");
        }
        Ok(true)
    }

    fn finish(&mut self) -> Result<(), &'static str> {
        *self.slot.activated.borrow_mut() = Some(core::mem::take(&mut self.data));
        Ok(())
    }
}
