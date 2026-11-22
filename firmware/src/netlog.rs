//! Logging to USB serial and, while a client is connected, to TCP port [`PORT`].
//!
//! Usage: `nc <adapter> 3333` shows all log output, including decoded telegrams.

use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant};
use embedded_io_async::Write;
use log::{Log, Metadata, Record};

/// TCP port of the log server.
pub const PORT: u16 = 3333;

/// Lines waiting to be sent; when full (slow client), new lines are dropped.
static LINES: Channel<CriticalSectionRawMutex, String, 64> = Channel::new();
/// Lines are only queued while a client is connected.
static CLIENT_CONNECTED: AtomicBool = AtomicBool::new(false);
/// Set when a line was dropped because the queue was full.
static DROPPED: AtomicBool = AtomicBool::new(false);

struct Logger;

static LOGGER: Logger = Logger;

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let secs = Instant::now().as_millis() as f32 / 1000.0;
        // CR LF: serial terminals (picocom, screen, PuTTY) expect it
        esp_println::print!("{secs:9.3} {:<5} {}\r\n", record.level(), record.args());
        if CLIENT_CONNECTED.load(Ordering::Relaxed) {
            let line = format!("{secs:9.3} {:<5} {}\r\n", record.level(), record.args());
            if LINES.try_send(line).is_err() {
                DROPPED.store(true, Ordering::Relaxed);
            }
        }
    }

    fn flush(&self) {}
}

/// Installs the logger. The level comes from `ESP_LOG` at build time
/// (see `.cargo/esp-config.toml`), default `info`.
pub fn init() {
    let level = openebus_device::log_level(option_env!("ESP_LOG"));
    // SAFETY: called once at startup, before any other task runs (the target has
    // no compare-and-swap atomics, so the non-racy `set_logger` is unavailable).
    unsafe {
        let _ = log::set_logger_racy(&LOGGER);
        log::set_max_level_racy(level);
    }
}

/// Serves the log to one TCP client at a time.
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
        while LINES.try_receive().is_ok() {} // discard anything stale
        DROPPED.store(false, Ordering::Relaxed);
        CLIENT_CONNECTED.store(true, Ordering::Relaxed);
        log::info!("log client connected: {:?}", socket.remote_endpoint());

        let mut input = [0u8; 16];
        loop {
            match select(LINES.receive(), socket.read(&mut input)).await {
                Either::First(line) => {
                    // load + store: the target has no atomic swap; a race only
                    // loses a "dropped" notice
                    if DROPPED.load(Ordering::Relaxed) {
                        DROPPED.store(false, Ordering::Relaxed);
                        let _ = socket.write_all(b"[log lines dropped]\r\n").await;
                    }
                    if socket.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
                // client closed the connection (or error); input is ignored
                Either::Second(Ok(0) | Err(_)) => break,
                Either::Second(Ok(_)) => {}
            }
        }

        CLIENT_CONNECTED.store(false, Ordering::Relaxed);
        socket.abort();
        let _ = socket.flush().await;
    }
}
