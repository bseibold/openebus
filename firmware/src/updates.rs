//! Automatic firmware updates from a server (`docs/updates.md`): settings in
//! NVS, a minimal HTTP/1.1 client, and the periodic task. What can be decided
//! without hardware (settings, manifest, newer?, schedule, response head,
//! the checks of the downloaded image) is in
//! `openebus_device::{updates, httpclient, ota}`.
//!
//! The client is generic over [`Connector`]: [`Plain`] opens a TCP socket
//! (`http://`); a TLS connector wrapping the same socket (`https://`) plugs
//! in there without touching the rest.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use critical_section::Mutex;
use embassy_futures::select::{Either, select};
use embassy_net::tcp::TcpSocket;
use embassy_net::{IpAddress, Stack};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_io_async::{ErrorType, Read, Write};
use esp_hal_wifimanager::Key;
use log::{info, warn};
use openebus_device::httpclient::{self, HeadError, MAX_HEAD};
use openebus_device::ota::{OtaError, OtaParams, OtaSession, SignatureCheck, Source};
use openebus_device::updates::{
    self as core_updates, Available, Decision, LastResult, MAX_MANIFEST_LEN, Manifest,
    RunningBuild, ServerUrl, Settings, SettingsError, SettingsUpdate, UpdatesStatus,
};

use crate::{board, config, http, ws};

/// Default server of this build (`OPENEBUS_UPDATE_SERVER`, empty = none).
pub const DEFAULT_SERVER: &str = env!("OPENEBUS_UPDATE_SERVER");
/// Default channel: the build's.
pub const DEFAULT_CHANNEL: &str = env!("OPENEBUS_CHANNEL");

const fn parse_secs(s: &str) -> u64 {
    let b = s.as_bytes();
    let mut i = 0;
    let mut n = 0u64;
    while i < b.len() {
        n = n * 10 + (b[i] - b'0') as u64;
        i += 1;
    }
    n
}

/// First check after boot (`OPENEBUS_UPDATE_FIRST_CHECK_SECS`, default 5 min).
const FIRST_CHECK_SECS: u64 = parse_secs(env!("OPENEBUS_UPDATE_FIRST_CHECK_SECS"));
/// Seconds per "hour" of `interval_h` (`OPENEBUS_UPDATE_HOUR_SECS`, default
/// 3600; only smaller for testing).
const HOUR_SECS: u64 = parse_secs(env!("OPENEBUS_UPDATE_HOUR_SECS"));

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(20);
/// How long `POST /api/updates/check` waits for the answer.
const CHECK_WAIT: Duration = Duration::from_secs(45);
const USER_AGENT: &str = concat!("openebus-firmware/", env!("CARGO_PKG_VERSION"));

// ---------------------------------------------------------------------------
// State

struct State {
    settings: Settings,
    /// Uptime (seconds) of the last finished check.
    last_check: Option<u64>,
    /// A `Date` header seen: (Unix seconds, uptime seconds when received).
    anchor: Option<(u64, u64)>,
    last_result: Option<LastResult>,
    last_error: Option<String>,
    available: Option<Manifest>,
    busy: Option<&'static str>,
    /// Uptime (seconds) of the next scheduled check.
    next_check: u64,
}

static STATE: Mutex<RefCell<State>> = Mutex::new(RefCell::new(State {
    settings: Settings {
        auto: false,
        channel: String::new(),
        server: String::new(),
        interval_h: core_updates::DEFAULT_INTERVAL_H,
    },
    last_check: None,
    anchor: None,
    last_result: None,
    last_error: None,
    available: None,
    busy: None,
    next_check: 0,
}));

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    critical_section::with(|cs| f(&mut STATE.borrow_ref_mut(cs)))
}

fn uptime() -> u64 {
    Instant::now().as_secs()
}

fn random() -> u32 {
    esp_hal::rng::Rng::new().random()
}

/// The settings and state for `GET /api/updates` and the status.
pub fn status() -> UpdatesStatus {
    with_state(|s| {
        let (last_check, clock) = match (s.last_check, s.anchor) {
            (Some(t), Some((unix, at))) => (
                Some(unix.saturating_add_signed(t as i64 - at as i64)),
                "unix",
            ),
            (t, _) => (t, "uptime"),
        };
        UpdatesStatus {
            auto: s.settings.auto,
            channel: s.settings.effective_channel(DEFAULT_CHANNEL).into(),
            default_channel: DEFAULT_CHANNEL.into(),
            server: s.settings.effective_server(DEFAULT_SERVER).into(),
            server_setting: s.settings.server.clone(),
            default_server: DEFAULT_SERVER.into(),
            interval_h: s.settings.interval_h,
            last_check,
            clock,
            last_result: s.last_result,
            last_error: s.last_error.clone(),
            available: s.available.as_ref().map(Available::from_manifest),
            busy: s.busy,
        }
    })
}

// ---------------------------------------------------------------------------
// Settings storage (NVS, own keys)

const KEY_AUTO: Key = Key::from_str("oe_upd_auto");
const KEY_CHANNEL: Key = Key::from_str("oe_upd_chan");
const KEY_SERVER: Key = Key::from_str("oe_upd_srv");
const KEY_INTERVAL: Key = Key::from_str("oe_upd_int");

/// Loads the settings; call once at boot, after [`config::load`].
pub async fn load() {
    let settings = match config::nvs() {
        Some(nvs) => Settings::from_stored(
            nvs.get::<u8>(&KEY_AUTO).await.ok(),
            nvs.get::<String>(&KEY_CHANNEL).await.ok(),
            nvs.get::<String>(&KEY_SERVER).await.ok(),
            nvs.get::<u32>(&KEY_INTERVAL).await.ok(),
            DEFAULT_SERVER,
        ),
        None => Settings::default(),
    };
    info!(
        "updates: auto {}, server {:?}, channel {:?}, every {} h",
        settings.auto,
        settings.effective_server(DEFAULT_SERVER),
        settings.effective_channel(DEFAULT_CHANNEL),
        settings.interval_h
    );
    with_state(|s| s.settings = settings);
}

async fn save(settings: &Settings) -> Result<(), String> {
    let nvs = config::nvs().ok_or("settings storage unavailable")?;
    fn failed<E: core::fmt::Debug>(e: E) -> String {
        warn!("could not save the update settings: {e:?}");
        String::from("settings could not be saved")
    }
    nvs.set(&KEY_AUTO, u8::from(settings.auto))
        .await
        .map_err(failed)?;
    nvs.set(&KEY_INTERVAL, settings.interval_h)
        .await
        .map_err(failed)?;
    for (key, value) in [
        (&KEY_CHANNEL, &settings.channel),
        (&KEY_SERVER, &settings.server),
    ] {
        if value.is_empty() {
            // deleting a missing key is fine
            let _ = nvs.delete(key).await;
        } else {
            nvs.set(key, value.as_str()).await.map_err(failed)?;
        }
    }
    Ok(())
}

/// Validates, saves and applies new settings (`POST /api/updates`).
pub async fn set_settings(update: &SettingsUpdate) -> Result<UpdatesStatus, String> {
    let new = with_state(|s| s.settings.clone())
        .apply(update, DEFAULT_SERVER)
        .map_err(|e: SettingsError| e.message().to_string())?;
    save(&new).await?;
    info!("updates: settings changed: {new:?}");
    with_state(|s| {
        s.settings = new;
        // a shorter interval takes effect now
        let soon = uptime()
            + core_updates::next_check_at(
                0,
                u64::from(s.settings.interval_h) * HOUR_SECS,
                random(),
            );
        s.next_check = s.next_check.min(soon);
    });
    Ok(status())
}

// ---------------------------------------------------------------------------
// Requests from the web interface

/// Why a check or install cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    /// A check or download is already running.
    Busy,
    /// No server configured.
    NoServer,
    /// The task did not answer in time.
    Timeout,
}

impl RequestError {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Busy => "409 Conflict",
            Self::NoServer => "400 Bad Request",
            Self::Timeout => "504 Gateway Timeout",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Busy => "an update check or download is already running".into(),
            Self::NoServer => SettingsError::NoServer.message().into(),
            Self::Timeout => "the check takes too long, see the status".into(),
        }
    }
}

#[derive(Clone, Copy)]
enum Command {
    Check,
    Install,
}

static REQUEST: Signal<CriticalSectionRawMutex, Command> = Signal::new();
static FINISHED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Marks the task busy; `false` if it already is.
fn try_begin(what: &'static str) -> bool {
    with_state(|s| {
        if s.busy.is_some() {
            return false;
        }
        s.busy = Some(what);
        true
    })
}

fn queue(command: Command, what: &'static str) -> Result<(), RequestError> {
    if with_state(|s| s.settings.effective_server(DEFAULT_SERVER).is_empty()) {
        return Err(RequestError::NoServer);
    }
    if !try_begin(what) {
        return Err(RequestError::Busy);
    }
    FINISHED.reset();
    REQUEST.signal(command);
    Ok(())
}

/// `POST /api/updates/check`: asks the server and returns the new status.
pub async fn check_now() -> Result<UpdatesStatus, RequestError> {
    queue(Command::Check, "checking")?;
    with_timeout(CHECK_WAIT, FINISHED.wait())
        .await
        .map_err(|_| RequestError::Timeout)?;
    Ok(status())
}

/// `POST /api/updates/install`: installs the offered update (checking first
/// if none is known); returns at once, the status shows the progress.
pub fn install_now() -> Result<(), RequestError> {
    queue(Command::Install, "checking")
}

// ---------------------------------------------------------------------------
// HTTP client

/// Why a check or download failed.
#[derive(Debug)]
pub enum Error {
    /// The server URL is invalid or not supported (https without TLS).
    Url(&'static str),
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
    fn message(&self) -> String {
        match self {
            Self::Url(m) => (*m).into(),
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

/// Opens a connection to a server (the TLS plug-in point): `Stream` is any
/// byte stream; a TLS connector returns a TLS session over the TCP socket.
#[allow(
    async_fn_in_trait,
    reason = "single-core executor: the futures are never required to be Send"
)]
pub trait Connector {
    type Stream<'a>: Read + Write
    where
        Self: 'a;

    /// Connects to `addr:url.port`; `url.host` is the name (for SNI/Host).
    async fn connect<'a>(
        &'a mut self,
        url: &ServerUrl,
        addr: IpAddress,
    ) -> Result<Self::Stream<'a>, Error>;
}

/// Plain TCP (`http://`). The buffers live on the heap while connected.
pub struct Plain {
    stack: Stack<'static>,
    rx: Vec<u8>,
    tx: Vec<u8>,
}

impl Plain {
    pub fn new(stack: Stack<'static>) -> Self {
        Self {
            stack,
            rx: vec![0; 4096],
            tx: vec![0; 512],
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

impl Connector for Plain {
    type Stream<'a> = PlainStream<'a>;

    async fn connect<'a>(
        &'a mut self,
        url: &ServerUrl,
        addr: IpAddress,
    ) -> Result<PlainStream<'a>, Error> {
        if url.https {
            return Err(Error::Url(
                "https:// is not supported in this firmware yet, use http://",
            ));
        }
        let mut socket = TcpSocket::new(self.stack, &mut self.rx, &mut self.tx);
        socket.set_timeout(Some(IO_TIMEOUT));
        with_timeout(CONNECT_TIMEOUT, socket.connect((addr, url.port)))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::Connect)?;
        Ok(PlainStream(socket))
    }
}

async fn resolve(stack: Stack<'static>, host: &str) -> Result<IpAddress, Error> {
    if let Ok(ip) = host.parse::<core::net::Ipv4Addr>() {
        return Ok(IpAddress::Ipv4(ip));
    }
    let found = with_timeout(
        CONNECT_TIMEOUT,
        stack.dns_query(host, embassy_net::dns::DnsQueryType::A),
    )
    .await
    .map_err(|_| Error::Timeout)?
    .map_err(|_| Error::Dns)?;
    found.first().copied().ok_or(Error::Dns)
}

/// A response whose head is parsed; the body is read with [`Response::read`].
pub struct Response<S> {
    io: S,
    /// The head's buffer, holding the first body bytes from `pos` to `end`.
    buf: Vec<u8>,
    pos: usize,
    end: usize,
    remaining: u64,
    pub head: httpclient::ResponseHead,
}

impl<S: Read + Write> Response<S> {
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
            match with_timeout(IO_TIMEOUT, self.io.read(&mut out[..want])).await {
                Err(_) => return Err(Error::Timeout),
                Ok(Err(_)) => return Err(Error::Io),
                Ok(Ok(0)) => return Err(Error::Truncated),
                Ok(Ok(n)) => n,
            }
        };
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// `GET path` on the server: connects, sends the request, reads the head.
/// Anything but a 200 with a `Content-Length` is an error.
async fn get<'c, C: Connector>(
    connector: &'c mut C,
    stack: Stack<'static>,
    url: &ServerUrl,
    path: &str,
) -> Result<Response<C::Stream<'c>>, Error> {
    let addr = resolve(stack, &url.host).await?;
    let mut io = connector.connect(url, addr).await?;
    let request = httpclient::get_request(&url.host_header(), path, USER_AGENT);
    let sent = with_timeout(IO_TIMEOUT, async {
        io.write_all(request.as_bytes()).await?;
        io.flush().await
    })
    .await;
    match sent {
        Err(_) => return Err(Error::Timeout),
        Ok(Err(_)) => return Err(Error::Io),
        Ok(Ok(())) => {}
    }
    let mut buf = vec![0u8; MAX_HEAD];
    let mut end = 0;
    let head = loop {
        if end == buf.len() {
            return Err(Error::HeadTooLarge);
        }
        match with_timeout(IO_TIMEOUT, io.read(&mut buf[end..])).await {
            Err(_) => return Err(Error::Timeout),
            Ok(Err(_) | Ok(0)) => return Err(Error::Io),
            Ok(Ok(n)) => end += n,
        }
        match httpclient::parse_response_head(&buf[..end]) {
            Ok(Some(head)) => break head,
            Ok(None) => {}
            Err(e) => return Err(Error::Head(e)),
        }
    };
    if let Some(date) = head.date {
        with_state(|s| s.anchor = Some((date, uptime())));
    }
    // body bytes beyond the announced length are ignored
    let end = end.min(head.head_len + head.content_length as usize);
    Ok(Response {
        io,
        buf,
        pos: head.head_len,
        end,
        remaining: head.content_length,
        head,
    })
}

// ---------------------------------------------------------------------------
// Check and install

fn running_build(metadata: &openebus_image::Metadata<'_>) -> RunningBuild<'static> {
    RunningBuild {
        board: board::ID,
        build_time: metadata.build_time,
        secure_version: esp_bootloader_esp_idf::SECURE_VERSION,
        slot_size: crate::inactive_slot_size().unwrap_or(0),
    }
}

/// Asks the server; records the result in the state.
async fn check<C: Connector>(
    connector: &mut C,
    stack: Stack<'static>,
) -> Result<(Decision, Manifest), Error> {
    let (settings_server, channel) = with_state(|s| {
        (
            s.settings.effective_server(DEFAULT_SERVER).to_string(),
            s.settings.effective_channel(DEFAULT_CHANNEL).to_string(),
        )
    });
    let url = ServerUrl::parse(&settings_server)
        .map_err(|_| Error::Url("the update server URL is invalid"))?;
    let path = url.manifest_path(board::ID, &channel);
    info!("updates: checking {}{}", url.host_header(), path);
    let mut response = get(connector, stack, &url, &path).await?;
    if response.head.content_length > MAX_MANIFEST_LEN as u64 {
        return Err(Error::BodySize);
    }
    let mut body = vec![0u8; response.head.content_length as usize];
    let mut len = 0;
    while len < body.len() {
        len += response.read(&mut body[len..]).await?;
    }
    drop(response);
    let manifest = Manifest::parse(&body).map_err(|e| Error::Manifest(e.message()))?;
    let metadata = crate::image::block()
        .metadata()
        .expect("firmware block is valid");
    let decision = core_updates::decide(&manifest, &running_build(&metadata), &channel);
    Ok((decision, manifest))
}

/// A check with its bookkeeping (state, log). Returns the manifest if an
/// update is available.
async fn run_check<C: Connector>(connector: &mut C, stack: Stack<'static>) -> Option<Manifest> {
    with_state(|s| s.busy = Some("checking"));
    let result = check(connector, stack).await;
    let now = uptime();
    with_state(|s| {
        s.last_check = Some(now);
        s.busy = None;
    });
    match result {
        Ok((Decision::Available, manifest)) => {
            info!(
                "updates: {} (build {}) is available",
                manifest.version, manifest.build_time
            );
            with_state(|s| {
                s.last_result = Some(LastResult::Available);
                s.last_error = None;
                s.available = Some(manifest.clone());
            });
            Some(manifest)
        }
        Ok((Decision::UpToDate, _)) => {
            info!("updates: up to date");
            with_state(|s| {
                s.last_result = Some(LastResult::UpToDate);
                s.last_error = None;
                s.available = None;
            });
            None
        }
        Ok((Decision::Refused(r), _)) => fail(r.message().to_string()),
        Err(e) => fail(e.message()),
    }
}

fn fail(message: String) -> Option<Manifest> {
    warn!("updates: {message}");
    with_state(|s| {
        s.last_result = Some(LastResult::Error);
        s.last_error = Some(message);
        s.available = None;
        s.busy = None;
    });
    None
}

/// Downloads `manifest`'s image into the inactive slot; `Ok` once it is
/// verified and activated (restart to run it).
async fn download<C: Connector>(
    connector: &mut C,
    stack: Stack<'static>,
    manifest: &Manifest,
) -> Result<(), Error> {
    let (server, channel) = with_state(|s| {
        (
            s.settings.effective_server(DEFAULT_SERVER).to_string(),
            s.settings.effective_channel(DEFAULT_CHANNEL).to_string(),
        )
    });
    let url =
        ServerUrl::parse(&server).map_err(|_| Error::Url("the update server URL is invalid"))?;
    let path = url.file_path(board::ID, &channel, &manifest.file);
    info!("updates: downloading {}{}", url.host_header(), path);
    let secure_boot = crate::secure_boot::enforced();
    let running = http::running_firmware(secure_boot.as_ref());
    let mut sink = http::FlashSink::open().map_err(|e| {
        warn!("updates: OTA init failed: {e:?}");
        Error::Flash
    })?;
    let params = OtaParams {
        size: manifest.size,
        crc: manifest.crc32,
        signature: SignatureCheck::Required,
    };
    let source = Source::Server {
        manifest,
        channel: &channel,
    };
    // the image must be what the manifest announces, and the checks of the
    // session refuse everything else before the first byte is written
    let mut session = OtaSession::new(params, source, &running, &mut sink).map_err(Error::Image)?;
    let mut response = get(connector, stack, &url, &path).await?;
    if response.head.content_length != u64::from(manifest.size) {
        return Err(Error::BodySize);
    }
    let mut chunk = vec![0u8; 4096];
    let mut last_log = 0;
    loop {
        let n = response.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let done = session.feed(&chunk[..n]).map_err(Error::Image)?;
        if done - last_log >= 128 * 1024 {
            last_log = done;
            info!("updates: {} of {} bytes", done, manifest.size);
        }
        // the eBUS driver and the web server keep running between chunks
        Timer::after_millis(1).await;
    }
    drop(response);
    session.finish().map_err(Error::Image)
}

/// Downloads and activates `manifest`; restarts on success.
async fn run_install<C: Connector>(connector: &mut C, stack: Stack<'static>, manifest: Manifest) {
    with_state(|s| s.busy = Some("downloading"));
    let result = download(connector, stack, &manifest).await;
    match result {
        Ok(()) => {
            info!("updates: {} installed, restarting", manifest.version);
            with_state(|s| {
                s.last_result = Some(LastResult::Installed);
                s.last_error = None;
                s.available = None;
            });
            Timer::after_millis(500).await;
            crate::leds::restart().await;
        }
        Err(e) => {
            fail(e.message());
        }
    }
}

// ---------------------------------------------------------------------------
// The task

/// The periodic check (first a few minutes after boot, then every
/// `interval_h` plus up to 10 %), and the commands of the web interface.
#[embassy_executor::task]
pub async fn run(stack: Stack<'static>) {
    let first = uptime() + core_updates::next_check_at(0, FIRST_CHECK_SECS, random());
    with_state(|s| s.next_check = first);
    info!("updates: first check at {first} s uptime");
    loop {
        let (next, busy) = with_state(|s| (s.next_check, s.busy.is_some()));
        let wait = next.saturating_sub(uptime()).clamp(1, 30);
        match select(REQUEST.wait(), Timer::after_secs(wait)).await {
            Either::First(command) => {
                let mut connector = Plain::new(stack);
                command_run(command, &mut connector, stack).await;
                FINISHED.signal(());
            }
            Either::Second(()) => {
                if uptime() >= next && !busy {
                    scheduled(stack).await;
                }
            }
        }
    }
}

async fn command_run<C: Connector>(command: Command, connector: &mut C, stack: Stack<'static>) {
    let available = match command {
        Command::Check => {
            run_check(connector, stack).await;
            return;
        }
        // an install uses what the last check offered, or asks first
        Command::Install => match with_state(|s| s.available.clone()) {
            Some(m) => Some(m),
            None => run_check(connector, stack).await,
        },
    };
    match available {
        Some(manifest) => run_install(connector, stack, manifest).await,
        None => with_state(|s| s.busy = None),
    }
}

/// The scheduled check; installs if `auto` is on and the bus is quiet.
async fn scheduled(stack: Stack<'static>) {
    let (auto, interval_h) = with_state(|s| (s.settings.auto, s.settings.interval_h));
    // the next one first: a failing check must not repeat at once
    let delay = u64::from(interval_h) * HOUR_SECS;
    let next = uptime() + core_updates::next_check_at(0, delay, random());
    with_state(|s| s.next_check = next);
    info!("updates: next check at {next} s uptime");
    if !auto || !try_begin("checking") {
        return;
    }
    let mut connector = Plain::new(stack);
    let Some(manifest) = run_check(&mut connector, stack).await else {
        return;
    };
    if core_updates::postpone_install(uptime(), ws::last_client_send_secs()) {
        info!("updates: a client is sending on the eBUS, installing at the next check");
        return;
    }
    run_install(&mut connector, stack, manifest).await;
}
