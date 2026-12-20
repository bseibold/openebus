//! The ESP32 implementation of the device logic's hardware traits
//! (`openebus_device::hal`): NVS storage, the system timer, the hardware RNG
//! and SHA accelerator, the board's button, the `defs` partition, and the
//! network connections of the update client and MQTT ([`Net`]: TCP, and TLS).

#[cfg(feature = "tls")]
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use embassy_net::tcp::{TcpReader, TcpSocket, TcpWriter};
use embassy_net::{IpAddress, Stack};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_io_async::{Error as IoError, ErrorKind, ErrorType, Read, Write};
use esp_hal_wifimanager::Key as NvsKey;
#[cfg(feature = "tls")]
use log::info;
use log::warn;
use openebus_device::hal::{
    Button, Clock, Crypto, DefsFlash, Dial, Duplex, FlashError, Key, NetError, Network, Random,
    Storage, StoreError, Tls,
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
        Key::Mqtt => NvsKey::from_str("oe_mqtt"),
        Key::MqttCa => NvsKey::from_str("oe_mqtt_ca"),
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

    async fn get_bytes(&self, key: Key) -> Option<Vec<u8>> {
        crate::config::nvs()?
            .get::<Vec<u8>>(&nvs_key(key))
            .await
            .ok()
    }

    async fn set_bytes(&self, key: Key, value: &[u8]) -> Result<(), StoreError> {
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

/// TLS record buffers: a record is up to 16 KB, so the read buffer must
/// hold one (plus the record header and the AEAD tag); the write buffer only
/// has to hold what we send at once (a request, the client handshake
/// messages, a publish).
#[cfg(feature = "tls")]
const TLS_READ_BUF: usize = crate::tls::READ_BUF;
#[cfg(feature = "tls")]
const TLS_WRITE_BUF: usize = crate::tls::WRITE_BUF;

/// The network: plain TCP or, with the `tls` feature, TLS 1.3 over TCP
/// (checked against a CA certificate, or not). All buffers live on the heap,
/// only while a client (the update check or download, an MQTT session) runs
/// (the TLS ones only while a TLS connection is open).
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
    /// The buffers of the update client: it mostly receives.
    pub fn new(stack: Stack<'static>) -> Self {
        Self::with_buffers(stack, 4096, 512)
    }

    /// TCP buffers of `rx` and `tx` bytes.
    pub fn with_buffers(stack: Stack<'static>, rx: usize, tx: usize) -> Self {
        Self {
            stack,
            rx: vec![0; rx],
            tx: vec![0; tx],
            #[cfg(feature = "tls")]
            tls_read: Vec::new(),
            #[cfg(feature = "tls")]
            tls_write: Vec::new(),
        }
    }
}

/// The two halves of a TCP socket, shared by the handles that use them: a
/// read goes through the reader half and a write through the writer half,
/// each behind its own `RefCell`, so a read and a write can be pending at
/// the same time (what `TlsConnection::split` needs from its socket, and
/// what [`Duplex::split`] hands out). A handle that finds its half busy fails
/// instead of waiting; it does not happen, as each half has one user.
struct Halves<'a> {
    reader: RefCell<TcpReader<'a>>,
    writer: RefCell<TcpWriter<'a>>,
    /// Last: it is aborted when the halves are gone (see [`Drop`]).
    socket: RefCell<TcpSocket<'a>>,
}

impl Drop for Halves<'_> {
    fn drop(&mut self) {
        self.socket.get_mut().abort();
    }
}

/// A handle to the [`Halves`] of a connected socket: cloning it shares them
/// (the stream, and its halves for [`Duplex::split`]).
#[derive(Clone)]
pub struct Tcp<'a>(Rc<Halves<'a>>);

impl<'a> Tcp<'a> {
    fn new(mut socket: TcpSocket<'a>) -> Self {
        let (reader, writer) = socket.split();
        // SAFETY: the halves only differ from the socket by the formal
        // borrow of `split`; they hold the stack and the socket's handle,
        // not a pointer into the socket, and move with it. They are kept
        // in the same `Halves` as the socket and are dropped before it, so
        // they never outlive it; and `Halves` is only reachable through
        // `Tcp` handles, which borrow the stream they were made by.
        let (reader, writer) = unsafe {
            (
                core::mem::transmute::<TcpReader<'_>, TcpReader<'a>>(reader),
                core::mem::transmute::<TcpWriter<'_>, TcpWriter<'a>>(writer),
            )
        };
        Self(Rc::new(Halves {
            reader: RefCell::new(reader),
            writer: RefCell::new(writer),
            socket: RefCell::new(socket),
        }))
    }

    fn close(&self) {
        if let Ok(mut socket) = self.0.socket.try_borrow_mut() {
            socket.close();
        }
    }
}

impl ErrorType for Tcp<'_> {
    type Error = embassy_net::tcp::Error;
}

// The borrow is held while the half reads or writes: that is what keeps a
// second user off it.
#[allow(clippy::await_holding_refcell_ref, reason = "see above")]
impl Read for Tcp<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let mut reader = self
            .0
            .reader
            .try_borrow_mut()
            .map_err(|_| embassy_net::tcp::Error::ConnectionReset)?;
        reader.read(buf).await
    }
}

#[allow(clippy::await_holding_refcell_ref, reason = "see the Read impl")]
impl Write for Tcp<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        let mut writer = self
            .0
            .writer
            .try_borrow_mut()
            .map_err(|_| embassy_net::tcp::Error::ConnectionReset)?;
        writer.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        let mut writer = self
            .0
            .writer
            .try_borrow_mut()
            .map_err(|_| embassy_net::tcp::Error::ConnectionReset)?;
        writer.flush().await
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
    Plain(Tcp<'a>),
    #[cfg(feature = "tls")]
    Tls {
        conn: Box<embedded_tls::TlsConnection<'a, Tcp<'a>, crate::tls::Suite>>,
        /// For closing the socket under the TLS session.
        tcp: Tcp<'a>,
    },
}

impl ErrorType for NetStream<'_> {
    type Error = StreamError;
}

impl Read for NetStream<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, StreamError> {
        match self {
            Self::Plain(s) => s.read(buf).await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls { conn, .. } => conn.read(buf).await.map_err(|e| StreamError(e.kind())),
        }
    }
}

impl Write for NetStream<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, StreamError> {
        match self {
            Self::Plain(s) => s.write(buf).await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls { conn, .. } => conn.write(buf).await.map_err(|e| StreamError(e.kind())),
        }
    }

    async fn flush(&mut self) -> Result<(), StreamError> {
        match self {
            Self::Plain(s) => s.flush().await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls { conn, .. } => conn.flush().await.map_err(|e| StreamError(e.kind())),
        }
    }
}

/// The reading half of a [`NetStream`].
pub enum NetReader<'a, 's>
where
    'a: 's,
{
    Plain(Tcp<'a>),
    #[cfg(feature = "tls")]
    Tls(embedded_tls::TlsReader<'s, Tcp<'a>, crate::tls::Suite>),
    #[cfg(not(feature = "tls"))]
    #[allow(dead_code, reason = "keeps the lifetime used")]
    Never(core::marker::PhantomData<&'s ()>),
}

/// The writing half of a [`NetStream`].
pub enum NetWriter<'a, 's>
where
    'a: 's,
{
    Plain(Tcp<'a>),
    #[cfg(feature = "tls")]
    Tls(embedded_tls::TlsWriter<'s, Tcp<'a>, crate::tls::Suite>),
    #[cfg(not(feature = "tls"))]
    #[allow(dead_code, reason = "keeps the lifetime used")]
    Never(core::marker::PhantomData<&'s ()>),
}

impl<'a: 's, 's> ErrorType for NetReader<'a, 's> {
    type Error = StreamError;
}

impl<'a: 's, 's> ErrorType for NetWriter<'a, 's> {
    type Error = StreamError;
}

impl<'a: 's, 's> Read for NetReader<'a, 's> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, StreamError> {
        match self {
            Self::Plain(s) => s.read(buf).await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls(s) => s.read(buf).await.map_err(|e| StreamError(e.kind())),
            #[cfg(not(feature = "tls"))]
            Self::Never(_) => Err(StreamError(ErrorKind::Other)),
        }
    }
}

impl<'a: 's, 's> Write for NetWriter<'a, 's> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, StreamError> {
        match self {
            Self::Plain(s) => s.write(buf).await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls(s) => s.write(buf).await.map_err(|e| StreamError(e.kind())),
            #[cfg(not(feature = "tls"))]
            Self::Never(_) => Err(StreamError(ErrorKind::Other)),
        }
    }

    async fn flush(&mut self) -> Result<(), StreamError> {
        match self {
            Self::Plain(s) => s.flush().await.map_err(|e| StreamError(e.kind())),
            #[cfg(feature = "tls")]
            Self::Tls(s) => s.flush().await.map_err(|e| StreamError(e.kind())),
            #[cfg(not(feature = "tls"))]
            Self::Never(_) => Err(StreamError(ErrorKind::Other)),
        }
    }
}

/// The halves share the TCP socket (see [`Halves`]); with TLS the session
/// is split by `TlsConnection::split`, so a record that is half read stays
/// with the reader, which nobody cancels.
impl<'a> Duplex for NetStream<'a> {
    type Reader<'s>
        = NetReader<'a, 's>
    where
        Self: 's;
    type Writer<'s>
        = NetWriter<'a, 's>
    where
        Self: 's;

    fn split(&mut self) -> (NetReader<'a, '_>, NetWriter<'a, '_>) {
        match self {
            Self::Plain(s) => (NetReader::Plain(s.clone()), NetWriter::Plain(s.clone())),
            #[cfg(feature = "tls")]
            Self::Tls { conn, .. } => {
                let (reader, writer) = conn.split();
                (NetReader::Tls(reader), NetWriter::Tls(writer))
            }
        }
    }

    async fn close(&mut self) {
        match self {
            Self::Plain(s) => s.close(),
            #[cfg(feature = "tls")]
            Self::Tls { tcp, .. } => tcp.close(),
        }
    }
}

async fn resolve(
    stack: Stack<'static>,
    host: &str,
    timeout: Duration,
) -> Result<IpAddress, NetError> {
    if let Ok(ip) = host.parse::<core::net::Ipv4Addr>() {
        return Ok(IpAddress::Ipv4(ip));
    }
    let found = with_timeout(
        timeout,
        stack.dns_query(host, embassy_net::dns::DnsQueryType::A),
    )
    .await
    .map_err(|_| NetError::Timeout)?
    .map_err(|_| NetError::Dns)?;
    found.first().copied().ok_or(NetError::Dns)
}

impl Network for Net {
    type Stream<'a> = NetStream<'a>;

    async fn connect<'a>(&'a mut self, dial: Dial<'_>) -> Result<NetStream<'a>, NetError> {
        #[cfg(not(feature = "tls"))]
        if dial.tls != Tls::Off {
            return Err(NetError::Unsupported("this firmware build has no TLS"));
        }
        let timeout = Duration::from_millis(dial.connect_timeout_ms);
        let addr = resolve(self.stack, dial.host, timeout).await?;
        #[cfg(feature = "tls")]
        {
            // the TLS buffers only while a TLS connection is open
            if dial.tls != Tls::Off {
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
        socket.set_timeout(Some(Duration::from_millis(dial.idle_timeout_ms)));
        with_timeout(timeout, socket.connect((addr, dial.port)))
            .await
            .map_err(|_| NetError::Timeout)?
            .map_err(|_| NetError::Connect)?;
        let tcp = Tcp::new(socket);
        #[cfg(feature = "tls")]
        if dial.tls != Tls::Off {
            use embedded_tls::{FlushPolicy, TlsConfig, TlsConnection, TlsContext};
            info!(
                "net: TCP connected, TLS handshake with {} (heap free {} bytes)",
                dial.host,
                esp_alloc::HEAP.free()
            );
            let started = Instant::now();
            // RSA signature schemes are offered too (embedded-tls feature
            // `rsa`): servers with an RSA certificate (Fastly: raw./
            // release-assets.githubusercontent.com) abort the handshake
            // without them (seen as InvalidRecord).
            let mut config = TlsConfig::new();
            // SNI (and the certificate's name check) carries a name, never
            // an address
            if dial.host.parse::<core::net::Ipv4Addr>().is_err() {
                config = config.with_server_name(dial.host);
            }
            let mut conn = Box::new(TlsConnection::<_, crate::tls::Suite>::new(
                tcp.clone(),
                tls_read,
                tls_write,
            ));
            // `send` flushes each batch; no need to wait for the TCP ACK as
            // well
            conn.set_flush_policy(FlushPolicy::Relaxed);
            let ca = match dial.tls {
                Tls::Verified(der) => Some(der),
                _ => None,
            };
            let mut provider = crate::tls::Provider::new(ca);
            match with_timeout(timeout, conn.open(TlsContext::new(&config, &mut provider))).await {
                Err(_) => return Err(NetError::Timeout),
                Ok(Err(e)) => {
                    warn!("net: TLS handshake failed: {e:?}");
                    return Err(if provider.refused() {
                        NetError::Certificate
                    } else {
                        NetError::Tls
                    });
                }
                Ok(Ok(())) => {}
            }
            info!(
                "net: TLS handshake took {} ms, server {} (heap free {} bytes)",
                started.elapsed().as_millis(),
                if ca.is_some() {
                    "verified"
                } else {
                    "not verified (no CA certificate)"
                },
                esp_alloc::HEAP.free()
            );
            return Ok(NetStream::Tls { conn, tcp });
        }
        Ok(NetStream::Plain(tcp))
    }
}
