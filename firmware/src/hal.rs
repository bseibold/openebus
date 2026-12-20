//! The ESP32 implementation of the device logic's hardware traits
//! (`openebus_device::hal`): NVS storage, the system timer, the hardware RNG
//! and SHA accelerator, the board's button, the `defs` partition, and the
//! network connections of the update client ([`Net`]: TCP, and TLS).

#[cfg(feature = "tls")]
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use embassy_net::tcp::TcpSocket;
use embassy_net::{IpAddress, Stack};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_io_async::{Error as IoError, ErrorKind, ErrorType, Read, Write};
use esp_hal_wifimanager::Key as NvsKey;
#[cfg(feature = "tls")]
use log::info;
use log::warn;
use openebus_device::hal::{
    Button, Clock, Crypto, DefsFlash, FlashError, Key, NetError, Network, Random, Storage,
    StoreError,
};

/// The ESP32 hardware (nothing to hold: everything is global).
#[derive(Debug, Clone, Copy, Default)]
pub struct Esp;

/// NVS keys (in esp-hal-wifimanager's namespace). They are part of the
/// on-flash format: existing adapters keep their settings.
fn nvs_key(key: Key) -> NvsKey {
    match key {
        Key::Address => NvsKey::from_str("oe_address"),
        Key::TxEnabled => NvsKey::from_str("oe_tx_enabled"),
        Key::Lockout => NvsKey::from_str("oe_lockout"),
        Key::Retries => NvsKey::from_str("oe_retries"),
        Key::WebPassword => NvsKey::from_str("oe_web_pass"),
        Key::AllowPlain => NvsKey::from_str("oe_allow_plain"),
        Key::OwnerKeys => NvsKey::from_str("oe_owner_keys"),
        Key::Devices => NvsKey::from_str("oe_devices"),
        Key::UpdatesAuto => NvsKey::from_str("oe_upd_auto"),
        Key::UpdatesChannel => NvsKey::from_str("oe_upd_chan"),
        Key::UpdatesServer => NvsKey::from_str("oe_upd_srv"),
        Key::UpdatesInterval => NvsKey::from_str("oe_upd_int"),
    }
}

impl Storage for Esp {
    async fn get_u8(&self, key: Key) -> Option<u8> {
        crate::config::nvs()?.get::<u8>(&nvs_key(key)).await.ok()
    }

    async fn set_u8(&self, key: Key, value: u8) -> Result<(), StoreError> {
        let nvs = crate::config::nvs().ok_or(StoreError)?;
        nvs.set(&nvs_key(key), value).await.map_err(|e| {
            warn!("could not save {key:?}: {e:?}");
            StoreError
        })
    }

    async fn get_u32(&self, key: Key) -> Option<u32> {
        crate::config::nvs()?.get::<u32>(&nvs_key(key)).await.ok()
    }

    async fn set_u32(&self, key: Key, value: u32) -> Result<(), StoreError> {
        let nvs = crate::config::nvs().ok_or(StoreError)?;
        nvs.set(&nvs_key(key), value).await.map_err(|e| {
            warn!("could not save {key:?}: {e:?}");
            StoreError
        })
    }

    async fn get_str(&self, key: Key) -> Option<String> {
        crate::config::nvs()?
            .get::<String>(&nvs_key(key))
            .await
            .ok()
    }

    async fn set_str(&self, key: Key, value: &str) -> Result<(), StoreError> {
        let nvs = crate::config::nvs().ok_or(StoreError)?;
        nvs.set(&nvs_key(key), value).await.map_err(|e| {
            warn!("could not save {key:?}: {e:?}");
            StoreError
        })
    }

    async fn delete(&self, key: Key) -> Result<(), StoreError> {
        let nvs = crate::config::nvs().ok_or(StoreError)?;
        nvs.delete(&nvs_key(key)).await.map_err(|e| {
            warn!("could not delete {key:?}: {e:?}");
            StoreError
        })
    }
}

impl Clock for Esp {
    fn now_ms(&self) -> u64 {
        Instant::now().as_millis()
    }

    async fn sleep_ms(&self, ms: u64) {
        Timer::after_millis(ms).await;
    }
}

impl Random for Esp {
    fn random16(&self) -> [u8; 16] {
        let rng = esp_hal::rng::Rng::new();
        let mut bytes = [0u8; 16];
        for chunk in bytes.chunks_mut(4) {
            chunk.copy_from_slice(&rng.random().to_le_bytes());
        }
        bytes
    }
}

impl Crypto for Esp {
    /// On the SHA accelerator (about 4 times faster than software).
    async fn pbkdf2(&self, password: &[u8], salt: &[u8], iterations: u32) -> Option<[u8; 32]> {
        crate::hwsha::pbkdf2(password, salt, iterations).await
    }
}

impl Button for Esp {
    fn has_button(&self) -> bool {
        crate::leds::has_button()
    }

    fn confirm_waiting_ms(&self) -> Option<u64> {
        crate::leds::confirm_waiting_ms()
    }
}

/// The `defs` partition (`crate::flashmap`): reads go to where it is
/// mapped into memory, writes through [`crate::flash`]. The soundness rules
/// of [`DefsFlash`] apply to the mapped memory: the flash cache holds what
/// the CPU reads, a write goes through the SPI flash controller (not
/// through the pointers the library holds), and the callers write only
/// where nothing is borrowed. [`DefsFlash::defs_map`] hands out the mapping
/// itself, no copy.
impl DefsFlash for Esp {
    fn defs_size(&self) -> Option<u32> {
        crate::flashmap::partition().map(|(_, size)| size)
    }

    fn defs_sector_size(&self) -> u32 {
        4096
    }

    fn defs_erase(&self, offset: u32) -> Result<(), FlashError> {
        let (base, _) = crate::flashmap::partition().ok_or(FlashError)?;
        crate::flash()
            .erase(base + offset, base + offset + 4096)
            .map_err(|e| {
                warn!("defs: erase at {offset:#x} failed: {e:?}");
                FlashError
            })
    }

    fn defs_write(&self, offset: u32, bytes: &[u8]) -> Result<(), FlashError> {
        let (base, _) = crate::flashmap::partition().ok_or(FlashError)?;
        crate::flash().write_nor(base + offset, bytes).map_err(|e| {
            warn!("defs: write at {offset:#x} failed: {e:?}");
            FlashError
        })
    }

    fn defs_invalidate(&self) {
        crate::flashmap::invalidate();
    }

    fn defs_copy(&self, offset: u32, out: &mut [u8]) -> Result<(), FlashError> {
        let from = offset as usize;
        let bytes = crate::flashmap::defs()
            .and_then(|part| part.get(from..from.checked_add(out.len())?))
            .ok_or(FlashError)?;
        out.copy_from_slice(bytes);
        Ok(())
    }

    fn defs_map(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
        let from = offset as usize;
        crate::flashmap::defs()?.get(from..from.checked_add(len as usize)?)
    }
}

// ---------------------------------------------------------------------------
// Network

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(20);

/// TLS record buffers: a record is up to 16 KB, so the read buffer must
/// hold one (plus the record header and the AEAD tag); the write buffer only
/// has to hold what we send (a request, the client handshake messages).
#[cfg(feature = "tls")]
const TLS_READ_BUF: usize = crate::tls::READ_BUF;
#[cfg(feature = "tls")]
const TLS_WRITE_BUF: usize = crate::tls::WRITE_BUF;

/// The network: plain TCP (`http://`) or, with the `tls` feature, TLS 1.3
/// over TCP (`https://`). All buffers live on the heap, only while a check
/// or download runs (the TLS ones only while an `https://` connection is
/// open).
pub struct Net {
    stack: Stack<'static>,
    rx: Vec<u8>,
    tx: Vec<u8>,
    #[cfg(feature = "tls")]
    tls_read: Vec<u8>,
    #[cfg(feature = "tls")]
    tls_write: Vec<u8>,
}

impl Net {
    pub fn new(stack: Stack<'static>) -> Self {
        Self {
            stack,
            rx: vec![0; 4096],
            tx: vec![0; 512],
            #[cfg(feature = "tls")]
            tls_read: Vec::new(),
            #[cfg(feature = "tls")]
            tls_write: Vec::new(),
        }
    }
}

/// A TCP connection, aborted when dropped.
pub struct PlainStream<'a>(TcpSocket<'a>);

impl ErrorType for PlainStream<'_> {
    type Error = embassy_net::tcp::Error;
}

impl Read for PlainStream<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.0.read(buf).await
    }
}

impl Write for PlainStream<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.0.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush().await
    }
}

impl Drop for PlainStream<'_> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The error of a [`NetStream`].
#[derive(Debug)]
pub struct StreamError(ErrorKind);

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl core::error::Error for StreamError {}

impl IoError for StreamError {
    fn kind(&self) -> ErrorKind {
        self.0
    }
}

/// A connection of the [`Net`].
pub enum NetStream<'a> {
    Plain(PlainStream<'a>),
    #[cfg(feature = "tls")]
    Tls(Box<embedded_tls::TlsConnection<'a, PlainStream<'a>, embedded_tls::Aes128GcmSha256>>),
}

impl ErrorType for NetStream<'_> {
    type Error = StreamError;
}

impl Read for NetStream<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, StreamError> {
        match self {
            Self::Plain(s) => s.read(buf).await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls(s) => s.read(buf).await.map_err(|e| StreamError(e.kind())),
        }
    }
}

impl Write for NetStream<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, StreamError> {
        match self {
            Self::Plain(s) => s.write(buf).await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls(s) => s.write(buf).await.map_err(|e| StreamError(e.kind())),
        }
    }

    async fn flush(&mut self) -> Result<(), StreamError> {
        match self {
            Self::Plain(s) => s.flush().await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls(s) => s.flush().await.map_err(|e| StreamError(e.kind())),
        }
    }
}

async fn resolve(stack: Stack<'static>, host: &str) -> Result<IpAddress, NetError> {
    if let Ok(ip) = host.parse::<core::net::Ipv4Addr>() {
        return Ok(IpAddress::Ipv4(ip));
    }
    let found = with_timeout(
        CONNECT_TIMEOUT,
        stack.dns_query(host, embassy_net::dns::DnsQueryType::A),
    )
    .await
    .map_err(|_| NetError::Timeout)?
    .map_err(|_| NetError::Dns)?;
    found.first().copied().ok_or(NetError::Dns)
}

impl Network for Net {
    type Stream<'a> = NetStream<'a>;

    async fn connect<'a>(
        &'a mut self,
        host: &str,
        port: u16,
        https: bool,
    ) -> Result<NetStream<'a>, NetError> {
        #[cfg(not(feature = "tls"))]
        if https {
            return Err(NetError::Unsupported(
                "https:// is not supported by this firmware build (without TLS), use http://",
            ));
        }
        let addr = resolve(self.stack, host).await?;
        #[cfg(feature = "tls")]
        {
            // the TLS buffers only while a TLS connection is open
            if https {
                self.tls_read = vec![0; TLS_READ_BUF];
                self.tls_write = vec![0; TLS_WRITE_BUF];
            } else {
                self.tls_read = Vec::new();
                self.tls_write = Vec::new();
            }
        }
        #[cfg(feature = "tls")]
        let Self {
            stack,
            rx,
            tx,
            tls_read,
            tls_write,
        } = self;
        #[cfg(not(feature = "tls"))]
        let Self { stack, rx, tx } = self;
        let mut socket = TcpSocket::new(*stack, rx, tx);
        socket.set_timeout(Some(IO_TIMEOUT));
        with_timeout(CONNECT_TIMEOUT, socket.connect((addr, port)))
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|_| NetError::Connect)?;
        let socket = PlainStream(socket);
        #[cfg(feature = "tls")]
        if https {
            use embedded_tls::{Aes128GcmSha256, TlsConfig, TlsConnection, TlsContext};
            info!(
                "updates: TCP connected, TLS handshake with {host} (heap free {} bytes)",
                esp_alloc::HEAP.free()
            );
            let started = Instant::now();
            // RSA signature schemes are offered too (embedded-tls feature
            // `rsa`): servers with an RSA certificate (Fastly: raw./
            // release-assets.githubusercontent.com) abort the handshake
            // without them (seen as InvalidRecord).
            let mut config = TlsConfig::new();
            // SNI carries a name, never an address
            if host.parse::<core::net::Ipv4Addr>().is_err() {
                config = config.with_server_name(host);
            }
            let mut tls = Box::new(TlsConnection::<_, Aes128GcmSha256>::new(
                socket, tls_read, tls_write,
            ));
            // no certificate verification: the image signature is what
            // authenticates the update
            let provider = crate::tls::Provider::new(None);
            match with_timeout(IO_TIMEOUT, tls.open(TlsContext::new(&config, provider))).await {
                Err(_) => return Err(NetError::Timeout),
                Ok(Err(e)) => {
                    warn!("updates: TLS handshake failed: {e:?}");
                    return Err(NetError::Tls);
                }
                Ok(Ok(())) => {}
            }
            info!(
                "updates: TLS handshake took {} ms (heap free {} bytes)",
                started.elapsed().as_millis(),
                esp_alloc::HEAP.free()
            );
            return Ok(NetStream::Tls(tls));
        }
        Ok(NetStream::Plain(socket))
    }
}
