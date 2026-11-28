//! Logging to USB serial, to a RAM ring buffer that survives restarts, and to
//! TCP port [`PORT`].
//!
//! Every line gets a timestamp (seconds since boot) and goes into the ring buffer;
//! `--- boot N, reset reason X ---` separates the boots. A client of the port
//! (`nc <adapter> 3333`) first gets the buffer, then live lines; `GET /api/log`
//! returns the buffer.

use core::cell::RefCell;
use core::fmt::{self, Write as _};

use critical_section::Mutex;
use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};
use embedded_io_async::Write;
use log::{Log, Metadata, Record};
use openebus_device::ringlog::{Attach, RingLog};

/// TCP port of the log server.
pub const PORT: u16 = 3333;

/// Size of the log memory (header included).
const LOG_MEMORY: usize = 6144;
/// Longest log line (longer ones are cut).
const MAX_LINE: usize = 256;

/// The log memory: RTC fast RAM (8 KB on the ESP32-C3), which is neither
/// cleared nor initialised by software, panic, watchdog or deep-sleep resets
/// (the `persistent` attribute zeroes it only after a power-on reset). It is
/// not used by anything else in this firmware. The ring buffer validates its
/// own header, so garbage (e.g. a reset during a write) is discarded.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut LOG_MEMORY_AREA: [u8; LOG_MEMORY] = [0; LOG_MEMORY];

static RING: Mutex<RefCell<Option<RingLog<'static>>>> = Mutex::new(RefCell::new(None));
/// Signalled whenever a line was added (wakes the TCP server).
static NEW_LINE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

struct Logger;

static LOGGER: Logger = Logger;

/// A line being formatted on the stack; text beyond the end is cut.
struct Line {
    buf: [u8; MAX_LINE],
    len: usize,
}

impl fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        // keep room for the line end; cut on a character boundary
        let room = MAX_LINE - 1 - self.len;
        let mut n = s.len().min(room);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let ms = Instant::now().as_millis();
        let mut line = Line {
            buf: [0; MAX_LINE],
            len: 0,
        };
        let _ = write!(
            line,
            "{:4}.{:03} {:<5} {}",
            ms / 1000,
            ms % 1000,
            record.level(),
            record.args()
        );
        push(&line.buf[..line.len]);
    }

    fn flush(&self) {}
}

/// Reset reason for display.
struct Reason(Option<esp_hal::rtc_cntl::SocResetReason>);

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(reason) => write!(f, "{reason:?}"),
            None => f.write_str("unknown"),
        }
    }
}

/// Writes a finished line (without line end) to the serial port and the
/// ring buffer.
fn push(line: &[u8]) {
    // CR LF on serial: terminals (picocom, screen, PuTTY) expect it
    if let Ok(text) = core::str::from_utf8(line) {
        esp_println::print!("{text}\r\n");
    }
    critical_section::with(|cs| {
        if let Some(ring) = RING.borrow_ref_mut(cs).as_mut() {
            ring.push_line(line);
        }
    });
    NEW_LINE.signal(());
}

/// Installs the logger and attaches the log memory, keeping the previous boot's
/// lines unless this is a power-on reset (or the memory is invalid). The level
/// comes from `ESP_LOG` at build time (see `.cargo/esp-config.toml`), default
/// `info`.
pub fn init() {
    use esp_hal::rtc_cntl::SocResetReason::{ChipPowerOn, SysBrownOut};
    let reason = esp_hal::system::reset_reason();
    let keep = !matches!(reason, None | Some(ChipPowerOn | SysBrownOut));
    // SAFETY: called once at startup, before any other task runs; nothing else
    // refers to the static.
    let memory: &'static mut [u8] = unsafe { &mut *core::ptr::addr_of_mut!(LOG_MEMORY_AREA) };
    let (ring, attach) = RingLog::attach(memory, keep);
    let boot = ring.boot();
    critical_section::with(|cs| *RING.borrow_ref_mut(cs) = Some(ring));

    let level = openebus_device::log_level(option_env!("ESP_LOG"));
    // SAFETY: as above (the target has no compare-and-swap atomics, so the
    // non-racy `set_logger` is unavailable).
    unsafe {
        let _ = log::set_logger_racy(&LOGGER);
        log::set_max_level_racy(level);
    }

    let mut line = Line {
        buf: [0; MAX_LINE],
        len: 0,
    };
    let _ = write!(
        line,
        "--- boot {boot}, reset reason {}, log {} ---",
        Reason(reason),
        match attach {
            Attach::Kept => "kept",
            Attach::Cleared => "cleared",
            Attach::Invalid => "invalid, cleared",
        }
    );
    push(&line.buf[..line.len]);
}

/// Copies buffered log bytes from position `from`; returns the count and the
/// next position (see `RingLog::read_from`).
fn read(from: u32, out: &mut [u8]) -> (usize, u32) {
    critical_section::with(|cs| {
        RING.borrow_ref(cs)
            .as_ref()
            .map_or((0, from), |ring| ring.read_from(from, out))
    })
}

/// Position of the oldest buffered byte.
fn oldest() -> u32 {
    critical_section::with(|cs| RING.borrow_ref(cs).as_ref().map_or(0, |r| r.begin()))
}

/// Writes the whole buffered log to `socket` (for `GET /api/log`).
pub async fn dump(socket: &mut TcpSocket<'_>) -> Result<(), embassy_net::tcp::Error> {
    let mut pos = oldest();
    let mut chunk = [0u8; 512];
    loop {
        let (n, next) = read(pos, &mut chunk);
        if n == 0 {
            return Ok(());
        }
        socket.write_all(&chunk[..n]).await?;
        pos = next;
    }
}

/// Serves the log to one TCP client at a time: first the buffered lines
/// (including those of the previous boot), then new lines as they appear.
#[embassy_executor::task]
pub async fn server(stack: Stack<'static>) {
    let mut rx_buffer = [0u8; 64];
    let mut tx_buffer = [0u8; 2048];
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx_buffer, &mut tx_buffer);
        socket.set_keep_alive(Some(Duration::from_secs(30)));
        socket.set_timeout(Some(Duration::from_secs(90)));
        if socket.accept(PORT).await.is_err() {
            continue;
        }
        if let Some(peer) = socket.remote_endpoint() {
            log::info!("log client connected: {peer}");
        }

        // A position in the ring buffer, so nothing is lost or repeated
        // between the replay and the live lines.
        let mut pos = oldest();
        let mut chunk = [0u8; 256];
        let mut input = [0u8; 16];
        'client: loop {
            let (n, next) = read(pos, &mut chunk);
            if n > 0 {
                if socket.write_all(&chunk[..n]).await.is_err() {
                    break;
                }
                pos = next;
                continue;
            }
            NEW_LINE.reset();
            // a line may have arrived between the read and the reset
            if read(pos, &mut chunk[..1]).0 > 0 {
                continue;
            }
            loop {
                match select(NEW_LINE.wait(), socket.read(&mut input)).await {
                    Either::First(()) => continue 'client,
                    // client closed the connection (or error); input is ignored
                    Either::Second(Ok(0) | Err(_)) => break 'client,
                    Either::Second(Ok(_)) => {}
                }
            }
        }

        socket.abort();
        let _ = socket.flush().await;
    }
}
