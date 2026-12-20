//! The simulated adapter's network: connections to servers on tokio TCP
//! sockets, plain only (an update server or an MQTT broker of the test or
//! the developer's machine). TLS answers "not simulated".

use std::io;
use std::time::Duration;

use embedded_io_async::{ErrorType, Read, Write};
use openebus_device::hal::{Dial, Duplex, NetError, Network, Tls};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{ReadHalf, WriteHalf};
use tokio::time::timeout;

/// Opens connections for the update client and MQTT.
#[derive(Debug, Default, Clone, Copy)]
pub struct SimNet;

/// A TCP connection.
pub struct SimStream(TcpStream);

impl ErrorType for SimStream {
    type Error = io::Error;
}

impl Read for SimStream {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
        self.0.read(buf).await
    }
}

impl Write for SimStream {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, io::Error> {
        self.0.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), io::Error> {
        self.0.flush().await
    }
}

/// The reading half of a [`SimStream`].
pub struct SimReader<'s>(ReadHalf<'s>);

/// The writing half of a [`SimStream`].
pub struct SimWriter<'s>(WriteHalf<'s>);

impl ErrorType for SimReader<'_> {
    type Error = io::Error;
}

impl ErrorType for SimWriter<'_> {
    type Error = io::Error;
}

impl Read for SimReader<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
        self.0.read(buf).await
    }
}

impl Write for SimWriter<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, io::Error> {
        self.0.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), io::Error> {
        self.0.flush().await
    }
}

impl Duplex for SimStream {
    type Reader<'s> = SimReader<'s>;
    type Writer<'s> = SimWriter<'s>;

    fn split(&mut self) -> (SimReader<'_>, SimWriter<'_>) {
        let (reader, writer) = self.0.split();
        (SimReader(reader), SimWriter(writer))
    }

    async fn close(&mut self) {
        let _ = self.0.shutdown().await;
    }
}

impl Network for SimNet {
    type Stream<'a> = SimStream;

    /// The idle timeout is not simulated (the sockets do not time out).
    async fn connect(&mut self, dial: Dial<'_>) -> Result<SimStream, NetError> {
        if dial.tls != Tls::Off {
            return Err(NetError::Unsupported("TLS is not simulated"));
        }
        let limit = Duration::from_millis(dial.connect_timeout_ms);
        let addrs: Vec<_> = timeout(limit, tokio::net::lookup_host((dial.host, dial.port)))
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|_| NetError::Dns)?
            .collect();
        if addrs.is_empty() {
            return Err(NetError::Dns);
        }
        let stream = timeout(limit, TcpStream::connect(&addrs[..]))
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|_| NetError::Connect)?;
        Ok(SimStream(stream))
    }
}
