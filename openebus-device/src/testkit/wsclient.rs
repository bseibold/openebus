//! [`WsClient`]: a WebSocket API client on an in-memory connection.

extern crate std;

use alloc::vec::Vec;
use core::cell::Cell;
use core::convert::Infallible;

use edge_ws::FrameType;
use embassy_futures::block_on;
use embedded_io_async::{ErrorType, Write};

use super::conn::MemConn;

/// What a client sends is collected here before it goes to the server.
struct Buf(Vec<u8>);

impl ErrorType for Buf {
    type Error = Infallible;
}

impl Write for Buf {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

/// The client side of a WebSocket connection to the device
/// ([`TestDevice::websocket`](super::TestDevice::websocket)). The server
/// side runs as a task of the kit: what the client sends is handled and
/// answered while the kit runs ([`TestDevice::run_for`](super::TestDevice::run_for)
/// or a [`TestDevice::call`](super::TestDevice::call)).
pub struct WsClient {
    pub(super) conn: MemConn,
    pub(super) read: Cell<usize>,
}

impl WsClient {
    /// Sends a text frame (a JSON message of the API).
    pub fn send(&self, json: &str) {
        let mut out = Buf(Vec::new());
        block_on(edge_ws::io::send(
            &mut out,
            FrameType::Text(false),
            Some(0x1234_5678),
            json.as_bytes(),
        ))
        .expect("a frame fits");
        self.conn.send(&out.0);
    }

    /// Closes the connection from the client's side.
    pub fn hang_up(&self) {
        self.conn.hang_up();
    }

    /// The HTTP head the server answered the upgrade with.
    pub fn head(&self) -> alloc::string::String {
        let out = self.conn.output();
        let end = out
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map_or(out.len(), |i| i + 4);
        alloc::string::String::from_utf8_lossy(&out[..end]).into_owned()
    }

    /// All the messages (JSON) the server sent since the connection was
    /// opened, in order.
    pub fn messages(&self) -> Vec<serde_json::Value> {
        let out = self.conn.output();
        let Some(end) = out.windows(4).position(|w| w == b"\r\n\r\n") else {
            return Vec::new();
        };
        let mut rest = &out[end + 4..];
        let mut buf = alloc::vec![0u8; 16 * 1024];
        let mut messages = Vec::new();
        while let Ok((kind, len)) = block_on(edge_ws::io::recv(&mut rest, &mut buf)) {
            if matches!(kind, FrameType::Text(_)) {
                messages.push(serde_json::from_slice(&buf[..len]).expect("a JSON message"));
            }
        }
        messages
    }

    /// The messages that came since the last call of this method.
    pub fn new_messages(&self) -> Vec<serde_json::Value> {
        let all = self.messages();
        let from = self.read.replace(all.len());
        all[from..].to_vec()
    }

    /// The `type` of every message so far.
    pub fn types(&self) -> Vec<alloc::string::String> {
        self.messages()
            .iter()
            .map(|m| m["type"].as_str().unwrap_or("").into())
            .collect()
    }

    /// The server closed the connection.
    pub fn closed(&self) -> bool {
        self.conn.closed()
    }
}
