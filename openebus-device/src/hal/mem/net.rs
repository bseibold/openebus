//! The network and the OTA slot in RAM: [`MemNet`] serves canned HTTP
//! responses, [`MemSlot`] is the inactive app slot (as [`OtaSink`]).

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::future::poll_fn;
use core::task::Poll;

use embedded_io_async::{ErrorType, Read, Write};
use openebus_image::sector::crc32;

use crate::hal::{Dial, Duplex, NetError, Network, Tls};
use crate::ota::{OtaParams, OtaSink};

/// One request a [`MemNet`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub host: String,
    pub port: u16,
    pub https: bool,
    /// The request path (HTTP; empty for a raw connection).
    pub path: String,
    /// The CA certificate the server was to be checked against.
    pub ca: Option<Vec<u8>>,
}

#[derive(Default)]
struct NetInner {
    /// Request path and the whole answer (head and body), as sent.
    routes: RefCell<Vec<(String, Vec<u8>)>>,
    requests: RefCell<Vec<Request>>,
    fail: Cell<Option<NetError>>,
    /// A broker answering MQTT: the CONNACK return code.
    mqtt: Cell<Option<u8>>,
    /// The broker hangs up after its CONNACK.
    hang_up: Cell<bool>,
    conns: RefCell<Vec<Rc<Conn>>>,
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

    /// Makes the network a MQTT broker instead of a web server: every
    /// connection stays open (reads wait) and its CONNECT is answered with a
    /// CONNACK of return code `code` (0: accepted). What the clients wrote is
    /// in [`Self::written`].
    pub fn broker(&self, code: u8) {
        self.0.mqtt.set(Some(code));
    }

    /// The broker closes every new connection right after its CONNACK
    /// (`false`: it keeps them).
    pub fn hang_up_after_connack(&self, hang_up: bool) {
        self.0.hang_up.set(hang_up);
    }

    /// The number of connections opened so far.
    pub fn connections(&self) -> usize {
        self.0.conns.borrow().len()
    }

    /// What the client wrote on connection `index` (0 is the first).
    pub fn written(&self, index: usize) -> Vec<u8> {
        self.0
            .conns
            .borrow()
            .get(index)
            .map(|c| c.request.borrow().clone())
            .unwrap_or_default()
    }

    /// The broker closes every connection: reads return 0 once what was
    /// sent has been read.
    pub fn drop_connections(&self) {
        for c in self.0.conns.borrow().iter() {
            c.closed.set(true);
        }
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

    async fn connect(&mut self, dial: Dial<'_>) -> Result<MemStream, NetError> {
        if let Some(e) = self.0.fail.get() {
            return Err(e);
        }
        let (https, ca) = match dial.tls {
            Tls::Off => (false, None),
            Tls::Unverified => (true, None),
            Tls::Verified(ca) => (true, Some(ca.to_vec())),
        };
        self.0.requests.borrow_mut().push(Request {
            host: dial.host.to_string(),
            port: dial.port,
            https,
            path: String::new(),
            ca,
        });
        // one request per connection: the same index
        let conn = Rc::new(Conn {
            index: self.0.conns.borrow().len(),
            ..Conn::default()
        });
        self.0.conns.borrow_mut().push(conn.clone());
        Ok(MemStream {
            net: self.0.clone(),
            conn,
        })
    }
}

/// The path of the request line in `request`.
fn request_path(request: &[u8]) -> String {
    String::from_utf8_lossy(request)
        .lines()
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .unwrap_or("")
        .to_string()
}

/// One connection's bytes.
#[derive(Default)]
struct Conn {
    /// Index of the connection and of its [`Request`].
    index: usize,
    /// What the client wrote.
    request: RefCell<Vec<u8>>,
    /// What the client has not read yet.
    response: RefCell<VecDeque<u8>>,
    /// The server closed: after the response, reads return 0.
    closed: Cell<bool>,
}

impl Conn {
    fn read(&self, net: &NetInner, buf: &mut [u8]) -> Poll<usize> {
        let mut response = self.response.borrow_mut();
        let n = buf.len().min(response.len()).min(MemNet::PIECE);
        for slot in &mut buf[..n] {
            *slot = response.pop_front().unwrap_or(0);
        }
        // HTTP: an empty response is the end. A broker keeps the connection
        // open (a read waits) until it closes it.
        if n > 0 || self.closed.get() || net.mqtt.get().is_none() {
            Poll::Ready(n)
        } else {
            Poll::Pending
        }
    }

    fn write(&self, net: &NetInner, buf: &[u8]) {
        let mut request = self.request.borrow_mut();
        request.extend_from_slice(buf);
        if let Some(code) = net.mqtt.get() {
            // CONNECT (type 1) is answered with CONNACK
            if buf.first() == Some(&0x10) && self.response.borrow().is_empty() {
                self.response.borrow_mut().extend([0x20, 0x02, 0x00, code]);
                self.closed.set(net.hang_up.get());
            }
            return;
        }
        if self.response.borrow().is_empty() && request.windows(4).any(|w| w == b"\r\n\r\n") {
            let path = request_path(&request);
            // the `Request` made when the connection opened learns its path
            if let Some(r) = net.requests.borrow_mut().get_mut(self.index) {
                r.path = path.clone();
            }
            let answer = net
                .routes
                .borrow()
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, r)| r.clone())
                .unwrap_or_else(|| b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec());
            self.response.borrow_mut().extend(answer);
        }
    }
}

/// A connection of the [`MemNet`].
pub struct MemStream {
    net: Rc<NetInner>,
    conn: Rc<Conn>,
}

impl ErrorType for MemStream {
    type Error = Infallible;
}

impl Write for MemStream {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        self.conn.write(&self.net, buf);
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Read for MemStream {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
        Ok(poll_fn(|_| self.conn.read(&self.net, buf)).await)
    }
}

/// The reading half of a [`MemStream`].
pub struct MemReader<'s>(&'s MemStream);

/// The writing half of a [`MemStream`].
pub struct MemWriter<'s>(&'s MemStream);

impl ErrorType for MemReader<'_> {
    type Error = Infallible;
}

impl ErrorType for MemWriter<'_> {
    type Error = Infallible;
}

impl Read for MemReader<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
        Ok(poll_fn(|_| self.0.conn.read(&self.0.net, buf)).await)
    }
}

impl Write for MemWriter<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        let s = self.0;
        s.conn.write(&s.net, buf);
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Duplex for MemStream {
    type Reader<'s> = MemReader<'s>;
    type Writer<'s> = MemWriter<'s>;

    fn split(&mut self) -> (MemReader<'_>, MemWriter<'_>) {
        (MemReader(self), MemWriter(self))
    }

    async fn close(&mut self) {
        self.conn.closed.set(true);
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
