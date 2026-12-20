//! The simulated adapter's network: connections to servers on tokio TCP
//! sockets, plain http only (an update server of the test or the
//! developer's machine).

use std::io;
use std::time::Duration;

use embedded_io_async::{ErrorType, Read, Write};
use openebus_device::hal::{NetError, Network};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// As on the adapter: resolving and connecting may take this long.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Opens connections for the update client.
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

impl Network for SimNet {
    type Stream<'a> = SimStream;

    async fn connect(&mut self, host: &str, port: u16, https: bool) -> Result<SimStream, NetError> {
        if https {
            return Err(NetError::Unsupported("https is not simulated"));
        }
        let addrs: Vec<_> = timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|_| NetError::Dns)?
            .collect();
        if addrs.is_empty() {
            return Err(NetError::Dns);
        }
        let stream = timeout(CONNECT_TIMEOUT, TcpStream::connect(&addrs[..]))
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|_| NetError::Connect)?;
        Ok(SimStream(stream))
    }
}
