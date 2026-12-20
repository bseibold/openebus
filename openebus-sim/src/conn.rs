//! The server's [`Connection`] on a tokio TCP stream.

use std::io;
use std::time::Duration;

use embedded_io_async::{ErrorType, Read, Write};
use openebus_device::server::Connection;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout_at};

/// An accepted connection. `boot` is the instant the adapter's clock
/// (`now_ms`) started at: deadlines are milliseconds on that clock.
pub struct SimConn {
    stream: TcpStream,
    boot: std::time::Instant,
}

impl SimConn {
    pub fn new(stream: TcpStream, boot: std::time::Instant) -> Self {
        Self { stream, boot }
    }
}

impl ErrorType for SimConn {
    type Error = io::Error;
}

impl Read for SimConn {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
        self.stream.read(buf).await
    }
}

impl Write for SimConn {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, io::Error> {
        self.stream.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), io::Error> {
        self.stream.flush().await
    }
}

impl Connection for SimConn {
    /// Nothing to do: the simulator's sockets do not time out.
    fn set_keep_alive(&mut self, _secs: Option<u64>) {}

    fn set_timeout(&mut self, _secs: Option<u64>) {}

    fn peer(&self) -> impl std::fmt::Debug {
        self.stream.peer_addr().ok()
    }

    async fn readable(&mut self) {
        // peek, not `readable()`: that stays ready after the data was read
        // (until a read finds nothing), and the session would wait in its
        // read; this also returns at the end of the stream
        let _ = self.stream.peek(&mut [0u8; 1]).await;
    }

    /// The simulator's sockets show a close by `readable` and a read of 0.
    fn is_open(&self) -> bool {
        true
    }

    async fn read_until(
        &mut self,
        buf: &mut [u8],
        deadline_ms: u64,
    ) -> Option<Result<usize, io::Error>> {
        let deadline = Instant::from_std(self.boot + Duration::from_millis(deadline_ms));
        timeout_at(deadline, self.stream.read(buf)).await.ok()
    }

    async fn close(&mut self) {
        let _ = self.stream.flush().await;
        let _ = self.stream.shutdown().await;
    }
}
