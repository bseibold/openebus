//! The `poll` plugin: reads values that are not sent on the bus often
//! enough. Listening is preferred: a read is only sent when no matching
//! telegram (from any sender, e.g. the controller's own polling) was seen for
//! `interval` seconds. The answers arrive like any other telegram, so they are
//! decoded and reach the other plugins and the web UI.
//!
//! ```toml
//! [[plugin]]
//! name = "poll"
//! [plugin.config]
//! interval = 3600                                    # default per read, seconds
//! [[plugin.config.read]]
//! dst = 0x08
//! register = 13033                                   # Wolf register (50 22)
//! interval = 86400
//! [[plugin.config.read]]
//! dst = 0x08
//! pb = 0x07
//! sb = 0x04                                          # any read request
//! ```
//!
//! Only reads: register writes (`50 23`) are refused.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use openebus::{Request, Telegram};
use serde::Deserialize;
use tokio::task::JoinHandle;

use crate::bus::Sender;
use crate::plugin::{Context, Event, Plugin};
use crate::util::hex_bytes;
use crate::web::state::State;
use crate::wolf;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollConfig {
    /// Seconds a value may go unseen before it is read (default per read).
    #[serde(default = "default_interval")]
    pub interval: u64,
    /// Seconds after the start before the first read, so that values the
    /// bus carries anyway are seen first.
    #[serde(default = "default_startup_delay")]
    pub startup_delay: u64,
    /// Seconds between two own requests at least; after failures (busy
    /// bus, collisions) the gap doubles, up to `max_gap`.
    #[serde(default = "default_gap")]
    pub gap: u64,
    #[serde(default = "default_max_gap")]
    pub max_gap: u64,
    /// Milliseconds without traffic before sending, so that requests go into
    /// pauses and not between a telegram and its follow-up.
    #[serde(default = "default_quiet_ms")]
    pub quiet_ms: u64,
    /// Spreads the next read of a value by up to this share of its interval
    /// (random), so that values do not come due all at once.
    #[serde(default = "default_jitter")]
    pub jitter: f64,
    /// Seconds before a failed read is tried again.
    #[serde(default = "default_retry")]
    pub retry: u64,
    #[serde(default)]
    pub read: Vec<ReadConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadConfig {
    /// Slave address.
    pub dst: u8,
    /// Wolf register: sends `50 22` with checksum.
    pub register: Option<u16>,
    /// Or any request: command and data (hex).
    pub pb: Option<u8>,
    pub sb: Option<u8>,
    #[serde(default)]
    pub data: String,
    /// Overrides the default `interval`.
    pub interval: Option<u64>,
}

fn default_interval() -> u64 {
    3600
}
fn default_startup_delay() -> u64 {
    300
}
fn default_gap() -> u64 {
    2
}
fn default_max_gap() -> u64 {
    30
}
fn default_quiet_ms() -> u64 {
    250
}
fn default_jitter() -> f64 {
    0.1
}
fn default_retry() -> u64 {
    60
}

/// What to send and how to recognise it on the bus.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Target {
    /// Wolf register of a slave: `50 22 xx lo hi` (the first byte is a
    /// checksum the controller does not compute, so it is not compared).
    Register { dst: u8, register: u16 },
    /// Exact request.
    Raw {
        dst: u8,
        pb: u8,
        sb: u8,
        data: Vec<u8>,
    },
}

impl Target {
    fn request(&self) -> Result<Request> {
        let (dst, pb, sb, data) = match self {
            Self::Register { dst, register } => (*dst, 0x50, 0x22, wolf::read_data(*register)),
            Self::Raw { dst, pb, sb, data } => (*dst, *pb, *sb, data.clone()),
        };
        Ok(Request::new(dst, pb, sb, &data)?)
    }

    /// True if `t` carries this value: the same read with an answer.
    fn matches(&self, t: &Telegram) -> bool {
        if t.response.is_none() {
            return false;
        }
        match self {
            Self::Register { dst, register } => {
                let [lo, hi] = register.to_le_bytes();
                t.dst == *dst
                    && t.pb == 0x50
                    && t.sb == 0x22
                    && t.data.len() == 3
                    && t.data[1..] == [lo, hi]
            }
            Self::Raw { dst, pb, sb, data } => {
                t.dst == *dst && t.pb == *pb && t.sb == *sb && t.data == *data
            }
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Register { dst, register } => format!("{dst:02x} register {register}"),
            Self::Raw { dst, pb, sb, data } => {
                format!("{dst:02x} {pb:02x}{sb:02x} {}", crate::util::hex(data))
            }
        }
    }
}

#[derive(Debug)]
struct Read {
    target: Target,
    interval: Duration,
}

impl PollConfig {
    fn reads(&self) -> Result<Vec<Read>> {
        if self.gap == 0 || self.max_gap < self.gap {
            bail!("gap must be > 0 and max_gap >= gap");
        }
        if !(0.0..=1.0).contains(&self.jitter) {
            bail!("jitter must be between 0 and 1");
        }
        let mut out: Vec<Read> = Vec::new();
        for (i, r) in self.read.iter().enumerate() {
            let target = match (r.register, r.pb, r.sb) {
                (Some(register), None, None) if r.data.is_empty() => Target::Register {
                    dst: r.dst,
                    register,
                },
                (None, Some(pb), Some(sb)) => {
                    if (pb, sb) == (0x50, 0x23) {
                        bail!("read {}: 50 23 is a register write, not a read", i + 1);
                    }
                    let data = hex_bytes(&r.data).ok_or_else(|| {
                        anyhow::anyhow!("read {}: data is not hex: {:?}", i + 1, r.data)
                    })?;
                    Target::Raw {
                        dst: r.dst,
                        pb,
                        sb,
                        data,
                    }
                }
                _ => bail!(
                    "read {}: give either register, or pb and sb (and data)",
                    i + 1
                ),
            };
            if is_master(r.dst) || r.dst == 0xfe || r.dst == 0xaa || r.dst == 0xa9 {
                bail!("read {}: {:02x} is not a slave address", i + 1, r.dst);
            }
            target.request()?;
            if out.iter().any(|x| x.target == target) {
                bail!("read {}: {} is listed twice", i + 1, target.describe());
            }
            let secs = r.interval.unwrap_or(self.interval);
            if secs == 0 {
                bail!("read {}: interval must be > 0", i + 1);
            }
            out.push(Read {
                target,
                interval: Duration::from_secs(secs),
            });
        }
        Ok(out)
    }
}

/// eBUS master addresses: both nibbles in {0, 1, 3, 7, f}.
fn is_master(a: u8) -> bool {
    let ok = |n: u8| matches!(n, 0x0 | 0x1 | 0x3 | 0x7 | 0xf);
    ok(a >> 4) && ok(a & 0xf)
}

/// When each value is due next: last seen on the bus (from anyone,
/// including us) plus its interval and a random spread.
type Seen = Arc<Mutex<HashMap<Target, Instant>>>;

/// A random duration in `0..=max`.
fn random_up_to(max: Duration) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    max.mul_f64((h.finish() as f64) / (u64::MAX as f64))
}

/// Shared between the event handler and the polling task.
#[derive(Clone)]
struct Shared {
    /// Next due time per value.
    due: Seen,
    /// When the last telegram was seen.
    last_traffic: Arc<Mutex<Instant>>,
}

impl Shared {
    fn seen(&self, read: &Read, jitter: f64, at: Instant) {
        let next = at + read.interval + random_up_to(read.interval.mul_f64(jitter));
        lock(&self.due).insert(read.target.clone(), next);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct PollPlugin {
    config: PollConfig,
    reads: Arc<Vec<Read>>,
    shared: Shared,
    task: Option<JoinHandle<()>>,
}

impl PollPlugin {
    pub fn new(config: PollConfig) -> Result<Self> {
        Ok(Self {
            reads: Arc::new(config.reads()?),
            config,
            shared: Shared {
                due: Seen::default(),
                last_traffic: Arc::new(Mutex::new(Instant::now())),
            },
            task: None,
        })
    }
}

impl Plugin for PollPlugin {
    fn start<'a>(&'a mut self, ctx: &'a Context) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            ctx.set_status(format!("{} values, none read yet", self.reads.len()));
            let c = &self.config;
            self.task = Some(tokio::spawn(poll(
                self.reads.clone(),
                self.shared.clone(),
                ctx.clone(),
                Timing {
                    startup_delay: Duration::from_secs(c.startup_delay),
                    gap: Duration::from_secs(c.gap),
                    max_gap: Duration::from_secs(c.max_gap),
                    quiet: Duration::from_millis(c.quiet_ms),
                    jitter: c.jitter,
                    retry: Duration::from_secs(c.retry),
                },
            )));
            Ok(())
        })
    }

    fn on_event<'a>(&'a mut self, event: &'a Event) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if let Event::Telegram(t) = event {
                let now = Instant::now();
                *lock(&self.shared.last_traffic) = now;
                for read in self.reads.iter() {
                    if read.target.matches(&t.telegram) {
                        self.shared.seen(read, self.config.jitter, now);
                    }
                }
            }
            Ok(())
        })
    }

    fn stop(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(task) = self.task.take() {
                task.abort();
                let _ = task.await;
            }
        })
    }
}

#[derive(Clone, Copy)]
struct Timing {
    startup_delay: Duration,
    gap: Duration,
    max_gap: Duration,
    quiet: Duration,
    jitter: f64,
    retry: Duration,
}

/// Gap before the next request: `gap`, doubled per failure in a row, at
/// most `max_gap`.
fn next_gap(timing: &Timing, failures: u32) -> Duration {
    timing
        .gap
        .saturating_mul(1u32 << failures.min(16))
        .min(timing.max_gap)
}

/// Counters for the status text.
#[derive(Default)]
struct Counts {
    sent: u64,
    failed: u64,
}

/// The reads that are due at `now`, most overdue first. Values never seen
/// are due from `start` on.
fn due(
    reads: &[Read],
    due_at: &HashMap<Target, Instant>,
    tried: &HashMap<Target, Instant>,
    start: Instant,
    now: Instant,
    retry: Duration,
) -> Vec<usize> {
    let mut due: Vec<(Duration, usize)> = reads
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let due_at = due_at.get(&r.target).copied().unwrap_or(start);
            let overdue = now.checked_duration_since(due_at)?;
            if tried.get(&r.target).is_some_and(|t| now < *t + retry) {
                return None;
            }
            Some((overdue, i))
        })
        .collect();
    due.sort_by_key(|d| std::cmp::Reverse(d.0));
    due.into_iter().map(|(_, i)| i).collect()
}

async fn poll(reads: Arc<Vec<Read>>, shared: Shared, ctx: Context, timing: Timing) {
    // values the bus carries anyway are seen during the startup delay;
    // the others are read after it
    tokio::time::sleep(timing.startup_delay).await;
    let start = Instant::now();
    let mut tried: HashMap<Target, Instant> = HashMap::new();
    let mut counts = Counts::default();
    let mut failures = 0u32;
    loop {
        tokio::time::sleep(next_gap(&timing, failures)).await;
        let next = loop {
            let now = Instant::now();
            let due = due(&reads, &lock(&shared.due), &tried, start, now, timing.retry);
            if let (Some(i), true) = (due.first(), bus_ready(&ctx.state)) {
                break *i;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        wait_for_pause(&shared, timing.quiet).await;
        let read = &reads[next];
        tried.insert(read.target.clone(), Instant::now());
        match send(&ctx.sender, &read.target).await {
            Ok(()) => {
                counts.sent += 1;
                failures = 0;
                // the answer is also seen as a telegram; this covers adapters
                // that do not report own telegrams
                shared.seen(read, timing.jitter, Instant::now());
                log::debug!("poll: read {}", read.target.describe());
            }
            Err(e) => {
                counts.failed += 1;
                failures += 1;
                log::info!(
                    "poll: reading {} failed: {e}; next request in {:?}",
                    read.target.describe(),
                    next_gap(&timing, failures)
                );
            }
        }
        ctx.set_status(format!(
            "{} values; {} reads sent, {} failed",
            reads.len(),
            counts.sent,
            counts.failed
        ));
    }
}

/// Waits until the bus had no traffic for `quiet`, at most 10 s (on a
/// constantly busy bus the adapter's arbitration still takes care).
async fn wait_for_pause(shared: &Shared, quiet: Duration) {
    let limit = Instant::now() + Duration::from_secs(10);
    loop {
        let idle = lock(&shared.last_traffic).elapsed();
        if idle >= quiet || Instant::now() >= limit {
            return;
        }
        tokio::time::sleep((quiet - idle).max(Duration::from_millis(20))).await;
    }
}

fn bus_ready(state: &State) -> bool {
    let s = state.status();
    s.connected && s.signal
}

async fn send(sender: &Sender, target: &Target) -> Result<()> {
    match sender.send(target.request()?).await {
        Ok(Some(_)) => Ok(()),
        Ok(None) => bail!("no response"),
        Err(e) => bail!("{e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn config(text: &str) -> Result<Vec<Read>> {
        toml::from_str::<PollConfig>(text)?.reads()
    }

    fn telegram(dst: u8, pb: u8, sb: u8, data: &[u8], response: bool) -> Telegram {
        Telegram {
            time: SystemTime::now(),
            src: 0x30,
            dst,
            pb,
            sb,
            data: data.to_vec(),
            response: response.then(|| vec![0x01, 0x00]),
            unanswered: false,
            rejected: false,
        }
    }

    #[test]
    fn parses_and_checks_reads() {
        let reads = config(
            "interval = 60\n[[read]]\ndst = 0x08\nregister = 13033\ninterval = 86400\n[[read]]\ndst = 0x08\npb = 0x07\nsb = 0x04",
        )
        .unwrap();
        assert_eq!(reads[0].interval, Duration::from_secs(86400));
        assert_eq!(reads[1].interval, Duration::from_secs(60));
        assert_eq!(
            reads[0].target.request().unwrap(),
            Request::new(0x08, 0x50, 0x22, &wolf::read_data(13033)).unwrap()
        );
        let err = |t: &str| config(t).unwrap_err().to_string();
        assert!(err("[[read]]\ndst = 0x08\npb = 0x50\nsb = 0x23\ndata = \"00\"").contains("write"));
        assert!(err("[[read]]\ndst = 0x08").contains("either"));
        assert!(err("[[read]]\ndst = 0x30\nregister = 1").contains("not a slave"));
        assert!(
            err("[[read]]\ndst = 8\nregister = 1\n[[read]]\ndst = 8\nregister = 1")
                .contains("twice")
        );
        assert!(err("[[read]]\ndst = 8\nregister = 1\ntypo = 1").contains("typo"));
    }

    #[test]
    fn recognises_reads_on_the_bus() {
        let reg = Target::Register {
            dst: 0x08,
            register: 13033,
        };
        let [lo, hi] = 13033u16.to_le_bytes();
        // the controller's reads carry cc instead of the checksum
        assert!(reg.matches(&telegram(0x08, 0x50, 0x22, &[0xcc, lo, hi], true)));
        assert!(!reg.matches(&telegram(0x08, 0x50, 0x22, &[0xcc, lo, hi], false)));
        assert!(!reg.matches(&telegram(0x51, 0x50, 0x22, &[0xcc, lo, hi], true)));
        assert!(!reg.matches(&telegram(0x08, 0x50, 0x22, &[0xcc, lo + 1, hi], true)));
        let raw = Target::Raw {
            dst: 0x08,
            pb: 0x07,
            sb: 0x04,
            data: vec![],
        };
        assert!(raw.matches(&telegram(0x08, 0x07, 0x04, &[], true)));
        assert!(!raw.matches(&telegram(0x08, 0x07, 0x04, &[1], true)));
    }

    #[test]
    fn only_unseen_values_are_due() {
        let reads = config("[[read]]\ndst = 8\nregister = 1\ninterval = 100\n[[read]]\ndst = 8\nregister = 2\ninterval = 100").unwrap();
        let t0 = Instant::now();
        let start = t0;
        let retry = Duration::from_secs(300);
        let mut seen = HashMap::new();
        let mut tried = HashMap::new();
        // nothing seen: both due, right at the start
        assert_eq!(due(&reads, &seen, &tried, start, t0, retry), [0, 1]);
        // register 1 seen on the bus at t0: due at t0 + 100, only 2 is due now
        seen.insert(reads[0].target.clone(), t0 + Duration::from_secs(100));
        assert_eq!(due(&reads, &seen, &tried, start, t0, retry), [1]);
        // a failed try waits for `retry`
        tried.insert(reads[1].target.clone(), t0);
        assert!(
            due(
                &reads,
                &seen,
                &tried,
                start,
                t0 + Duration::from_secs(10),
                retry
            )
            .is_empty()
        );
        // later, 2 (never seen, due since the start) before 1 (due since t0 + 100)
        let later = t0 + Duration::from_secs(400);
        assert_eq!(due(&reads, &seen, &tried, start, later, retry), [1, 0]);
        // a value never seen is due right after the start, however long its interval
        let daily = config("[[read]]\ndst = 8\nregister = 1\ninterval = 86400").unwrap();
        assert_eq!(
            due(&daily, &HashMap::new(), &HashMap::new(), start, t0, retry),
            [0]
        );
    }

    #[test]
    fn paces_requests() {
        let timing = Timing {
            startup_delay: Duration::ZERO,
            gap: Duration::from_secs(2),
            max_gap: Duration::from_secs(30),
            quiet: Duration::from_millis(250),
            jitter: 0.1,
            retry: Duration::from_secs(300),
        };
        let gaps: Vec<u64> = (0..7).map(|f| next_gap(&timing, f).as_secs()).collect();
        assert_eq!(gaps, [2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(next_gap(&timing, 1000).as_secs(), 30);
        let defaults: PollConfig = toml::from_str("").unwrap();
        assert_eq!(
            (
                defaults.gap,
                defaults.max_gap,
                defaults.quiet_ms,
                defaults.retry
            ),
            (2, 30, 250, 60)
        );
        assert!(
            toml::from_str::<PollConfig>("gap = 0")
                .unwrap()
                .reads()
                .is_err()
        );
        assert!(
            toml::from_str::<PollConfig>("jitter = 2.0")
                .unwrap()
                .reads()
                .is_err()
        );
    }

    #[test]
    fn spreads_due_times() {
        let reads = config("[[read]]\ndst = 8\nregister = 1\ninterval = 1000").unwrap();
        let shared = Shared {
            due: Seen::default(),
            last_traffic: Arc::new(Mutex::new(Instant::now())),
        };
        let t0 = Instant::now();
        let mut offsets = std::collections::HashSet::new();
        for _ in 0..20 {
            shared.seen(&reads[0], 0.1, t0);
            let at = lock(&shared.due)[&reads[0].target];
            let extra = at - (t0 + Duration::from_secs(1000));
            assert!(extra <= Duration::from_secs(100), "{extra:?}");
            offsets.insert(extra);
        }
        assert!(offsets.len() > 1, "random spread");
    }
}
