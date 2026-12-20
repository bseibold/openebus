//! The simulator's log: everything the `log` crate gets is also written
//! into a ring buffer (`openebus_device::ringlog`, as the adapter keeps its
//! log in RAM), which `GET /api/log` returns. The buffer is the process's,
//! shared by all simulators in it (a test process runs several).

use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use log::{Log, Metadata, Record};
use openebus_device::ringlog::RingLog;

/// Bytes of log kept.
const SIZE: usize = 64 * 1024;

struct Capture {
    ring: Mutex<RingLog<'static>>,
    /// The logger that also gets everything (stderr), if any.
    inner: Option<Box<dyn Log>>,
    start: Instant,
}

static CAPTURE: OnceLock<Capture> = OnceLock::new();

impl Log for Capture {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record) {
        if let Some(inner) = &self.inner {
            inner.log(record);
        }
        if !self.enabled(record.metadata()) {
            return;
        }
        let ms = self.start.elapsed().as_millis();
        let mut line = String::new();
        let _ = write!(
            line,
            "{:4}.{:03} {:<5} {}",
            ms / 1000,
            ms % 1000,
            record.level(),
            record.args()
        );
        if let Ok(mut ring) = self.ring.lock() {
            ring.push_line(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Some(inner) = &self.inner {
            inner.flush();
        }
    }
}

/// Installs the capturing logger, passing every record on to `inner` (for
/// stderr); the level is the current `log::max_level`. Without it
/// [`ensure`] installs one on the first start of a simulator. `false` if
/// some logger is installed already.
pub fn install(inner: Option<Box<dyn Log>>) -> bool {
    let buf: &'static mut [u8] = Box::leak(vec![0u8; SIZE].into_boxed_slice());
    let (ring, _) = RingLog::attach(buf, false);
    let capture = CAPTURE.get_or_init(|| Capture {
        ring: Mutex::new(ring),
        inner,
        start: Instant::now(),
    });
    log::set_logger(capture).is_ok()
}

/// Makes sure the log is captured (at level `info` unless a level is set).
pub(crate) fn ensure() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        if install(None) && log::max_level() == log::LevelFilter::Off {
            log::set_max_level(log::LevelFilter::Info);
        }
    });
}

/// Writes the buffered log.
pub(crate) fn read(from: u32, out: &mut [u8]) -> (usize, u32) {
    CAPTURE
        .get()
        .and_then(|c| c.ring.lock().ok())
        .map_or((0, from), |ring| ring.read_from(from, out))
}

/// Position of the oldest buffered byte.
pub(crate) fn begin() -> u32 {
    CAPTURE
        .get()
        .and_then(|c| c.ring.lock().ok())
        .map_or(0, |ring| ring.begin())
}
