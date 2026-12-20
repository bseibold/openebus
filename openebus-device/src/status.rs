//! The status page (`GET /`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;
use core::net::Ipv4Addr;

use openebus_api::Config;

use crate::driver::{DriverStats, SendFailures};
use crate::rollback::{LastRollback, RollbackStatus, TrialStatus};
use crate::secureboot::{SecureBootState, hex};
use crate::selfcheck::SignatureStatus;
use crate::timing::{ArbitrationStats, DelayHistogram, T_VMAX_US, T_ZMIN_US};
use crate::updates::UpdatesStatus;

/// Everything shown on the status page.
pub struct StatusInfo<'a> {
    pub version: &'a str,
    /// Git commit of the build (`-dirty` for uncommitted changes).
    pub commit: &'a str,
    /// Build ID (`YYYYMMDD-HHMMSS` of `build_time`).
    pub build: &'a str,
    pub board: &'a str,
    /// Board id, release channel, dirty flag and build time (Unix seconds)
    /// from the firmware block. The build time is the commit time, or for a
    /// dirty build (uncommitted changes) the time of the build.
    pub board_id: &'a str,
    pub channel: &'a str,
    pub dirty: bool,
    pub build_time: u64,
    /// `secure_version` of the ESP app descriptor of the running firmware.
    pub secure_version: u32,
    /// Result of the boot self-check of the image in flash.
    pub signature: SignatureStatus,
    /// Names of the trusted keys (indexed by the signers in `signature`).
    pub trusted_names: &'a [&'a str],
    /// Key ids of the trusted keys (same order as `trusted_names`), to name
    /// the chip's Secure Boot keys.
    pub trusted_keys: &'a [[u8; 32]],
    /// What the eFuses say about Secure Boot.
    pub secure_boot: &'a SecureBootState,
    /// With Secure Boot on: the self-check found a valid signature of the
    /// running image by one of the chip's keys (`None` while pending).
    pub chip_signed: Option<bool>,
    pub uptime_secs: u64,
    /// Random number of this boot: a restart changes it.
    pub boot_id: u64,
    pub ip: Ipv4Addr,
    pub rssi: Option<i8>,
    pub free_heap: usize,
    /// Heap size (all regions).
    pub heap_total: usize,
    /// Heap bytes in use at most since boot.
    pub heap_peak: usize,
    /// Main stack: size and bytes used at most since boot.
    pub stack_total: usize,
    pub stack_peak: usize,
    /// RAM of the chip.
    pub ram_total: usize,
    /// Size of the running firmware image and of its app slot.
    pub image_size: Option<u32>,
    pub slot_size: Option<u32>,
    pub flash_size: usize,
    /// The TX line rested at the transmitter-off level at boot (`None`: not
    /// checked); sending is impossible otherwise.
    pub tx_rest_ok: Option<bool>,
    pub config: Config,
    pub bus: DriverStats,
    pub losses: Losses,
    pub arbitration: ArbitrationStats,
    pub log_port: u16,
    /// Automatic updates: settings and last result.
    pub updates: UpdatesStatus,
    /// Trial of a new firmware, last rollback.
    pub rollback: RollbackStatus,
}

impl StatusInfo<'_> {
    fn signature_text(&self) -> String {
        self.signature.describe(self.trusted_names)
    }
}

/// `812 KB`, or `-` if unknown.
fn kb(bytes: Option<u32>) -> String {
    bytes.map_or_else(|| String::from("-"), |b| format!("{} KB", b.div_ceil(1024)))
}

pub fn status_text(info: &StatusInfo<'_>) -> String {
    let uptime = info.uptime_secs;
    let rssi = info
        .rssi
        .map_or_else(|| String::from("-"), |r| format!("{r} dBm"));
    let delay = match info.arbitration.delay_range_us() {
        Some((min, max)) => format!(
            "{min} … {max} µs (target {T_ZMIN_US} … {})",
            T_ZMIN_US + T_VMAX_US
        ),
        None => String::from("-"),
    };
    let (bus, config) = (&info.bus, &info.config);
    let mut s = String::new();
    let _ = write!(
        s,
        "openebus-firmware {version}\n\
         {time_label} {build}\n\
         channel:    {channel}\n\
         signature:  {signature}\n\
         secure ver: {secure_version}\n\
         secure boot: {secure_boot}\n\
         {secure_boot_extra}\
         board:      {board}\n\
         uptime:     {d}d {h:02}:{m:02}:{sec:02}\n\
         ip:         {ip}\n\
         rssi:       {rssi}\n\
         heap:       {heap_used} of {heap_total} bytes used, at most {heap_peak} (RAM {ram_kb} KB)\n\
         stack:      at most {stack_peak} of {stack_total} bytes used\n\
         firmware:   {image} of {slot} (flash {flash_kb} KB)\n\
         updates:    {updates}\n\
         {rollback}\
         \n\
         address:    {address:02x}\n\
         sending:    {tx}\n\
         TX at rest: {tx_rest}\n\
         lockout:    {lockout}\n\
         retries:    {retries}\n\
         \n\
         eBUS signal:           {signal}\n\
         eBUS bytes received:   {bytes}\n\
         telegrams decoded:     {decoded}\n\
         telegrams unanswered:  {unanswered}\n\
         telegrams rejected:    {rejected}\n\
         telegrams failed:      {failed}\n\
         receive errors:        {rx_errors}\n\
         lost: bytes / decoder / API: {rx_dropped} / {decoder_missed} / {api_missed}\n\
         sent ok / failed:      {sent_ok} / {sent_failed}\n\
         send failures:         {send_failures}\n\
         arbitration rounds lost: {rounds_lost} to others, {rounds_unseen} own address not seen\n\
         arbitrations:          {attempts} ({missed} SYNs missed)\n\
         arbitration delay:     {delay}\n\
         \n\
         api:    ws://{ip}/ws\n\
         web:    http://{ip}/\n\
         log:    nc {ip} {log_port}\n",
        version = info.version,
        build = info.build,
        time_label = if info.dirty {
            "built:     "
        } else {
            "committed: "
        },
        channel = info.channel,
        signature = info.signature_text(),
        secure_version = info.secure_version,
        secure_boot = info
            .secure_boot
            .summary(info.trusted_keys, info.trusted_names),
        secure_boot_extra = secure_boot_extra(info),
        board = info.board,
        d = uptime / 86400,
        h = uptime / 3600 % 24,
        m = uptime / 60 % 60,
        sec = uptime % 60,
        ip = info.ip,
        heap_used = info.heap_total.saturating_sub(info.free_heap),
        heap_total = info.heap_total,
        heap_peak = info.heap_peak,
        stack_peak = info.stack_peak,
        stack_total = info.stack_total,
        ram_kb = info.ram_total / 1024,
        image = kb(info.image_size),
        slot = kb(info.slot_size),
        flash_kb = info.flash_size / 1024,
        updates = info.updates.summary(),
        rollback = rollback_lines(&info.rollback),
        address = config.address.0,
        tx = if config.tx_enabled {
            "enabled"
        } else {
            "disabled"
        },
        tx_rest = match info.tx_rest_ok {
            Some(true) => "ok (transmitter off)",
            Some(false) => "WRONG level: sending blocked (TX polarity?)",
            None => "-",
        },
        lockout = config.lockout,
        retries = config.retries,
        signal = if bus.signal { "present" } else { "none" },
        bytes = bus.bytes,
        decoded = bus.decoded,
        unanswered = bus.unanswered,
        rejected = bus.rejected,
        failed = bus.failed,
        rx_errors = bus.rx_errors,
        rx_dropped = info.losses.rx_dropped,
        decoder_missed = info.losses.decoder_missed,
        api_missed = info.losses.api_missed,
        sent_ok = bus.sent_ok,
        sent_failed = bus.sent_failed,
        send_failures = match bus.send_failures.summary() {
            s if s.is_empty() => String::from("-"),
            s => s,
        },
        rounds_lost = bus.arbitration_rounds.lost,
        rounds_unseen = bus.arbitration_rounds.unseen,
        attempts = info.arbitration.attempts,
        missed = info.arbitration.missed,
        log_port = info.log_port,
    );
    s
}

/// Lines under `updates:` while a new firmware is on trial and after a
/// rollback, each ending in a newline and indented to continue the block.
fn rollback_lines(r: &RollbackStatus) -> String {
    let mut s = String::new();
    if let Some(t) = &r.trial {
        let _ = write!(
            s,
            "trial:      new firmware, rollback in {} s",
            t.deadline_s
        );
        if !t.waiting_for.is_empty() {
            let _ = write!(s, " unless {} is seen", t.waiting_for.join(" and "));
        }
        s.push('\n');
    }
    if let Some(l) = &r.last_rollback {
        let _ = writeln!(s, "rolled back: firmware of {} ({})", l.build, l.reason);
    }
    s
}

/// Extra lines under `secure boot:`, each ending in a newline: the chip's
/// anti-rollback counter, whether the running image carries a chip key's
/// signature, and the test key warning.
fn secure_boot_extra(info: &StatusInfo<'_>) -> String {
    let sb = info.secure_boot;
    let mut s = String::new();
    if sb.enabled {
        let signed = match info.chip_signed {
            None => "checking",
            Some(true) => "yes",
            Some(false) => "NO (the bootloader would refuse this image)",
        };
        let _ = writeln!(s, "  eFuse secure version {}", sb.secure_version);
        let _ = writeln!(s, "  image signed by a chip key: {signed}");
    }
    if let Some(warning) = sb.warning() {
        let _ = writeln!(s, "{warning}");
    }
    s
}

/// More for the status JSON (`GET /api/status`) than the text page shows.
pub struct StatusExtra<'a> {
    /// The saved WiFi network.
    pub ssid: Option<&'a str>,
    /// A web interface password is set.
    pub password_set: bool,
    /// The request may change settings: an active session, the right
    /// password (HTTP Basic), or no password set.
    pub authorized: bool,
    /// The request's session (cookie), if any.
    pub session: Option<crate::session::Info>,
    /// Plain passwords are accepted (HTTP Basic, plain login).
    pub allow_plain: bool,
    /// Seconds a button login (of any client) still waits for the press.
    pub button_pending_s: Option<u64>,
}

#[derive(serde::Serialize)]
struct JsonSession {
    via: crate::session::Via,
    pending: bool,
    expires_s: u64,
}

#[derive(serde::Serialize)]
struct Json<'a> {
    firmware: JsonFirmware<'a>,
    board: &'a str,
    uptime_secs: u64,
    boot_id: String,
    wifi: JsonWifi<'a>,
    memory: JsonMemory,
    config: openebus_api::Config,
    bus: JsonBus<'a>,
    password_set: bool,
    authorized: bool,
    /// The request's session, or `null`.
    session: Option<JsonSession>,
    allow_plain: bool,
    /// Seconds a button login still waits for the press, or `null`.
    button_pending_s: Option<u64>,
    log_port: u16,
    tx_rest_ok: Option<bool>,
    updates: &'a UpdatesStatus,
}

#[derive(serde::Serialize)]
struct JsonMemory {
    heap_free: usize,
    heap_total: usize,
    heap_peak: usize,
    stack_total: usize,
    stack_peak: usize,
    ram_total: usize,
    image_size: Option<u32>,
    slot_size: Option<u32>,
    flash_size: usize,
}

#[derive(serde::Serialize)]
struct JsonFirmware<'a> {
    board: &'a str,
    version: &'a str,
    channel: &'a str,
    commit: &'a str,
    dirty: bool,
    /// Build ID (`YYYYMMDD-HHMMSS` UTC) of `build_time`.
    build: &'a str,
    /// Unix seconds: the commit time, or for a dirty build the time of the
    /// build (`time_kind`). Orders updates.
    build_time: u64,
    /// What `build_time` is: `"commit"` or `"build"` (dirty).
    time_kind: &'static str,
    /// `secure_version` of the ESP app descriptor (anti-rollback counter).
    secure_version: u32,
    signature: JsonSignature<'a>,
    secure_boot: JsonSecureBoot<'a>,
    /// A new firmware on trial (rolled back unless healthy in time), or `null`.
    trial: &'a Option<TrialStatus>,
    /// The last firmware that was rolled back, or `null`.
    last_rollback: &'a Option<LastRollback>,
}

#[derive(serde::Serialize)]
struct JsonSecureBoot<'a> {
    /// `SECURE_BOOT_EN`: the chip only boots images signed by one of `keys`.
    enabled: bool,
    /// Key digests in the eFuses (digest slots 0..2).
    keys: Vec<JsonChipKey<'a>>,
    /// Anti-rollback counter in the eFuses (`SECURE_VERSION`, bits set).
    efuse_secure_version: u32,
    /// Enabled, and the public test key is a usable key.
    test_key: bool,
    /// Enabled: the running image carries a valid signature by one of
    /// `keys` (boot self-check); `null` if not enabled or still checking.
    image_signed_by_chip_key: Option<bool>,
    dis_download_mode: bool,
    security_download: bool,
    jtag: JsonJtag,
}

#[derive(serde::Serialize)]
struct JsonChipKey<'a> {
    slot: u8,
    /// Key id (SHA-256 of the public key material, lower-case hex).
    digest: String,
    revoked: bool,
    /// `false` if the key block is read-protected (digest unknown).
    readable: bool,
    /// Name of the key if the firmware knows it (a trusted key or `test`).
    name: Option<&'a str>,
}

#[derive(serde::Serialize)]
struct JsonJtag {
    pad_disabled: bool,
    usb_disabled: bool,
    soft_disabled: bool,
}

/// `"pending"`, `"unsigned"`, `"untrusted"`, `"invalid"`, `"mismatch"`, `"error"` or
/// `{"signed_by": ["test"]}`.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum JsonSignature<'a> {
    State(&'a str),
    SignedBy { signed_by: Vec<&'a str> },
}

#[derive(serde::Serialize)]
struct JsonWifi<'a> {
    ssid: Option<&'a str>,
    ip: String,
    rssi: Option<i8>,
}

#[derive(serde::Serialize)]
struct JsonBus<'a> {
    bytes: u32,
    decoded: u32,
    unanswered: u32,
    rejected: u32,
    failed: u32,
    rx_errors: u32,
    sent_ok: u32,
    sent_failed: u32,
    /// `sent_failed` by reason (the final error after retries).
    send_failures: SendFailures,
    /// Lost arbitration rounds (retried ones included): another master won.
    arbitration_lost_rounds: u32,
    /// Arbitration rounds where the own address did not appear at all.
    arbitration_unseen_rounds: u32,
    /// Received bytes dropped (the driver's input queue was full).
    rx_dropped: u32,
    /// Telegrams the decoder missed (it fell behind the event queue).
    decoder_missed: u32,
    /// Events API clients missed, summed over all clients.
    api_missed: u32,
    /// Bus signal present (stable SYNs).
    signal: bool,
    arbitrations: u32,
    syn_missed: u32,
    /// Measured arbitration delay range in µs, `null` before the first.
    arbitration_delay_us: Option<(u32, u32)>,
    arbitration_target_us: (u64, u64),
    arbitration_histogram: JsonHistogram<'a>,
    arbitration_write_histogram: JsonHistogram<'a>,
    arbitration_entry_histogram: JsonHistogram<'a>,
    arbitration_others_histogram: JsonHistogram<'a>,
}

/// Arbitration delay histogram: bin `i` counts delays in
/// `start_us + i·width_us … start_us + (i+1)·width_us`.
#[derive(serde::Serialize)]
struct JsonHistogram<'a> {
    start_us: u32,
    width_us: u32,
    counts: &'a [u32],
    below: u32,
    above: u32,
}

impl<'a> JsonHistogram<'a> {
    fn new(h: &'a DelayHistogram) -> Self {
        Self {
            start_us: h.start_us,
            width_us: h.width_us,
            counts: &h.counts,
            below: h.below,
            above: h.above,
        }
    }
}

/// The status as JSON, for the web interface.
pub fn status_json(info: &StatusInfo<'_>, extra: &StatusExtra<'_>) -> String {
    let bus = &info.bus;
    let json = Json {
        firmware: JsonFirmware {
            board: info.board_id,
            version: info.version,
            channel: info.channel,
            commit: info.commit,
            dirty: info.dirty,
            build: info.build,
            build_time: info.build_time,
            time_kind: if info.dirty { "build" } else { "commit" },
            secure_version: info.secure_version,
            signature: match info.signature {
                SignatureStatus::Signed(_) => JsonSignature::SignedBy {
                    signed_by: info.signature.signers(info.trusted_names),
                },
                other => JsonSignature::State(other.name()),
            },
            trial: &info.rollback.trial,
            last_rollback: &info.rollback.last_rollback,
            secure_boot: {
                let sb = info.secure_boot;
                JsonSecureBoot {
                    enabled: sb.enabled,
                    keys: sb
                        .keys
                        .iter()
                        .map(|k| JsonChipKey {
                            slot: k.slot,
                            digest: hex(&k.digest),
                            revoked: k.revoked,
                            readable: k.readable,
                            name: sb.key_name(k, info.trusted_keys, info.trusted_names),
                        })
                        .collect(),
                    efuse_secure_version: sb.secure_version,
                    test_key: sb.test_key_active(),
                    image_signed_by_chip_key: info.chip_signed.filter(|_| sb.enabled),
                    dis_download_mode: sb.dis_download_mode,
                    security_download: sb.enable_security_download,
                    jtag: JsonJtag {
                        pad_disabled: sb.dis_pad_jtag,
                        usb_disabled: sb.dis_usb_jtag,
                        soft_disabled: sb.soft_dis_jtag,
                    },
                }
            },
        },
        board: info.board,
        uptime_secs: info.uptime_secs,
        boot_id: format!("{:016x}", info.boot_id),
        wifi: JsonWifi {
            ssid: extra.ssid,
            ip: format!("{}", info.ip),
            rssi: info.rssi,
        },
        memory: JsonMemory {
            heap_free: info.free_heap,
            heap_total: info.heap_total,
            heap_peak: info.heap_peak,
            stack_total: info.stack_total,
            stack_peak: info.stack_peak,
            ram_total: info.ram_total,
            image_size: info.image_size,
            slot_size: info.slot_size,
            flash_size: info.flash_size,
        },
        config: info.config,
        bus: JsonBus {
            bytes: bus.bytes,
            decoded: bus.decoded,
            unanswered: bus.unanswered,
            rejected: bus.rejected,
            failed: bus.failed,
            rx_errors: bus.rx_errors,
            sent_ok: bus.sent_ok,
            sent_failed: bus.sent_failed,
            send_failures: bus.send_failures,
            arbitration_lost_rounds: bus.arbitration_rounds.lost,
            arbitration_unseen_rounds: bus.arbitration_rounds.unseen,
            rx_dropped: info.losses.rx_dropped,
            decoder_missed: info.losses.decoder_missed,
            api_missed: info.losses.api_missed,
            signal: bus.signal,
            arbitrations: info.arbitration.attempts,
            syn_missed: info.arbitration.missed,
            arbitration_delay_us: info.arbitration.delay_range_us(),
            arbitration_target_us: (T_ZMIN_US, T_ZMIN_US + T_VMAX_US),
            arbitration_histogram: JsonHistogram::new(&info.arbitration.histogram),
            arbitration_write_histogram: JsonHistogram::new(&info.arbitration.written),
            arbitration_entry_histogram: JsonHistogram::new(&info.arbitration.entry),
            arbitration_others_histogram: JsonHistogram::new(&info.arbitration.others),
        },
        password_set: extra.password_set,
        authorized: extra.authorized,
        session: extra.session.map(|s| JsonSession {
            via: s.via,
            pending: s.pending,
            expires_s: s.remaining_ms.div_ceil(1000),
        }),
        allow_plain: extra.allow_plain,
        button_pending_s: extra.button_pending_s,
        log_port: info.log_port,
        tx_rest_ok: info.tx_rest_ok,
        updates: &info.updates,
    };
    serde_json::to_string(&json).unwrap_or_default()
}

/// What the periodic status line in the log shows.
pub struct StatusLine {
    pub uptime_secs: u64,
    /// `None` while WiFi is not connected (e.g. during setup).
    pub ip: Option<Ipv4Addr>,
    pub rssi: Option<i8>,
    pub free_heap: usize,
    pub bus: DriverStats,
    pub losses: Losses,
    /// eBUS bytes received since the previous line.
    pub new_bytes: u32,
}

/// One line for the log, e.g.
/// `status: up 0d 01:02:03, wifi 10.0.2.136 -61 dBm, heap 23456 B, eBUS 1520 bytes/min,
/// 84 telegrams, 0 failed, 0 rx errors, sent 0 ok / 0 failed`.
pub fn status_line(info: &StatusLine, interval_secs: u64) -> String {
    let uptime = info.uptime_secs;
    let wifi = match (info.ip, info.rssi) {
        (Some(ip), Some(rssi)) => format!("wifi {ip} {rssi} dBm"),
        (Some(ip), None) => format!("wifi {ip}"),
        (None, _) => String::from("wifi not connected"),
    };
    let signal = if !info.bus.signal {
        String::from("eBUS no signal")
    } else {
        let per_min = u64::from(info.new_bytes) * 60 / interval_secs.max(1);
        format!("eBUS {per_min} bytes/min")
    };
    let bus = &info.bus;
    format!(
        "status: up {d}d {h:02}:{m:02}:{sec:02}, {wifi}, heap {heap} B, {signal}, \
         {decoded} telegrams, {unanswered} unanswered, {failed} failed, {rx_errors} rx errors, \
         sent {sent_ok} ok / {sent_failed} failed{reasons}{lost}",
        d = uptime / 86400,
        h = uptime / 3600 % 24,
        m = uptime / 60 % 60,
        sec = uptime % 60,
        heap = info.free_heap,
        decoded = bus.decoded,
        unanswered = bus.unanswered,
        failed = bus.failed,
        rx_errors = bus.rx_errors,
        sent_ok = bus.sent_ok,
        sent_failed = bus.sent_failed,
        reasons = match bus.send_failures.summary() {
            s if s.is_empty() => s,
            s => format!(" ({s})"),
        },
        lost = info.losses.summary(),
    )
}

/// Events lost between the parts of the firmware: received bytes before the
/// driver, events (telegrams, results) before the decoder and the API
/// clients. All 0 unless something fell behind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Losses {
    /// Received bytes dropped: the driver's input queue was full.
    pub rx_dropped: u32,
    /// Telegrams the decoder missed (it fell behind the event queue).
    pub decoder_missed: u32,
    /// Events API clients missed, summed over all clients.
    pub api_missed: u32,
}

impl Losses {
    /// `, lost: ...` for the status line, empty if nothing was lost.
    pub fn summary(&self) -> String {
        if *self == Self::default() {
            return String::new();
        }
        format!(
            ", lost: {} bytes, {} decoder, {} API",
            self.rx_dropped, self.decoder_missed, self.api_missed
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::DEFAULT;

    #[test]
    fn text() {
        let mut arbitration = ArbitrationStats::new();
        arbitration.attempts = 2;
        arbitration.record_delay(0, 4320);
        let info = StatusInfo {
            version: "1.2.3",
            commit: "63e1e97a-dirty",
            build: "20261122-121530",
            board: "test board",
            board_id: "ebus-v5",
            channel: "dev",
            dirty: true,
            build_time: 1_700_000_000,
            secure_version: 0,
            signature: SignatureStatus::Pending,
            trusted_names: &["release", "test"],
            trusted_keys: &[],
            secure_boot: &SecureBootState::off(),
            chip_signed: None,
            uptime_secs: 90061, // 1d 01:01:01
            boot_id: 1,
            ip: Ipv4Addr::new(192, 168, 1, 50),
            rssi: Some(-61),
            free_heap: 1234,
            heap_total: 4000,
            heap_peak: 3100,
            stack_total: 85_040,
            stack_peak: 9_200,
            ram_total: 400 * 1024,
            image_size: Some(831_000),
            slot_size: Some(0x1f0000),
            flash_size: 4 << 20,
            tx_rest_ok: Some(true),
            config: DEFAULT,
            bus: DriverStats {
                decoded: 5,
                sent_failed: 3,
                send_failures: SendFailures {
                    no_response: 2,
                    arbitration_lost: 1,
                    ..Default::default()
                },
                arbitration_rounds: ebus_protocol::ArbitrationRounds { lost: 7, unseen: 1 },
                ..Default::default()
            },
            losses: Losses {
                rx_dropped: 2,
                decoder_missed: 3,
                api_missed: 4,
            },
            arbitration,
            log_port: 3333,
            updates: Default::default(),
            rollback: Default::default(),
        };
        let text = status_text(&info);
        for expected in [
            "openebus-firmware 1.2.3\n",
            "built:      20261122-121530\n",
            "channel:    dev\n",
            "signature:  checking\n",
            "uptime:     1d 01:01:01\n",
            "rssi:       -61 dBm\n",
            "heap:       2766 of 4000 bytes used, at most 3100 (RAM 400 KB)\n",
            "stack:      at most 9200 of 85040 bytes used\n",
            "firmware:   812 KB of 1984 KB (flash 4096 KB)\n",
            "address:    ff\n",
            "sending:    disabled\n",
            "TX at rest: ok (transmitter off)\n",
            "telegrams decoded:     5\n",
            "arbitration delay:     4320 … 4320 µs (target 4300 … 4360)\n",
            "lost: bytes / decoder / API: 2 / 3 / 4\n",
            "sent ok / failed:      0 / 3\n",
            "send failures:         arbitration lost 1, no response 2\n",
            "arbitration rounds lost: 7 to others, 1 own address not seen\n",
            "api:    ws://192.168.1.50/ws\n",
            "log:    nc 192.168.1.50 3333\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in\n{text}");
        }
    }

    #[test]
    fn unknown_values() {
        let info = StatusInfo {
            version: "1",
            commit: "c",
            build: "b",
            board: "b",
            board_id: "b",
            channel: "dev",
            dirty: false,
            build_time: 0,
            secure_version: 0,
            signature: SignatureStatus::Unsigned,
            trusted_names: &[],
            trusted_keys: &[],
            secure_boot: &SecureBootState::off(),
            chip_signed: None,
            uptime_secs: 0,
            boot_id: 0x0123_4567_89ab_cdef,
            ip: Ipv4Addr::UNSPECIFIED,
            rssi: None,
            free_heap: 0,
            heap_total: 0,
            heap_peak: 0,
            stack_total: 0,
            stack_peak: 0,
            ram_total: 0,
            image_size: None,
            slot_size: None,
            flash_size: 0,
            tx_rest_ok: None,
            config: DEFAULT,
            bus: DriverStats::default(),
            losses: Losses::default(),
            arbitration: ArbitrationStats::new(),
            log_port: 1,
            updates: Default::default(),
            rollback: Default::default(),
        };
        let text = status_text(&info);
        assert!(text.contains("rssi:       -\n"));
        assert!(text.contains("firmware:   - of - (flash 0 KB)\n"), "{text}");
        assert!(text.contains("arbitration delay:     -\n"));
    }

    #[test]
    fn line() {
        let mut info = StatusLine {
            uptime_secs: 3723,
            ip: Some(Ipv4Addr::new(10, 0, 2, 136)),
            rssi: Some(-61),
            free_heap: 23456,
            bus: DriverStats {
                bytes: 5000,
                decoded: 84,
                signal: true,
                ..Default::default()
            },
            losses: Losses::default(),
            new_bytes: 1520,
        };
        assert_eq!(
            status_line(&info, 60),
            "status: up 0d 01:02:03, wifi 10.0.2.136 -61 dBm, heap 23456 B, \
             eBUS 1520 bytes/min, 84 telegrams, 0 unanswered, 0 failed, 0 rx errors, \
             sent 0 ok / 0 failed"
        );
        info.ip = None;
        info.bus.signal = false;
        let text = status_line(&info, 60);
        assert!(text.contains("wifi not connected, "), "{text}");
        assert!(text.contains("eBUS no signal, "), "{text}");
        info.losses.decoder_missed = 5;
        let text = status_line(&info, 60);
        assert!(
            text.ends_with("sent 0 ok / 0 failed, lost: 0 bytes, 5 decoder, 0 API"),
            "{text}"
        );
    }

    #[test]
    fn json() {
        let info = StatusInfo {
            version: "1.2.3",
            commit: "abc",
            build: "20261122-120000",
            board: "b",
            board_id: "ebus-v5",
            channel: "beta",
            dirty: false,
            build_time: 1_700_000_000,
            secure_version: 0,
            signature: SignatureStatus::Pending,
            trusted_names: &["release", "test"],
            trusted_keys: &[],
            secure_boot: &SecureBootState::off(),
            chip_signed: None,
            uptime_secs: 5,
            boot_id: 2,
            ip: Ipv4Addr::new(10, 0, 2, 136),
            rssi: Some(-50),
            free_heap: 1000,
            heap_total: 3000,
            heap_peak: 0,
            stack_total: 0,
            stack_peak: 0,
            ram_total: 400 * 1024,
            image_size: Some(1000),
            slot_size: Some(2000),
            flash_size: 4 << 20,
            tx_rest_ok: Some(true),
            config: DEFAULT,
            bus: DriverStats {
                unanswered: 4,
                ..Default::default()
            },
            losses: Losses::default(),
            arbitration: ArbitrationStats::new(),
            log_port: 3333,
            updates: Default::default(),
            rollback: Default::default(),
        };
        let extra = StatusExtra {
            ssid: Some("home"),
            password_set: true,
            authorized: false,
            session: None,
            allow_plain: true,
            button_pending_s: None,
        };
        let v: serde_json::Value = serde_json::from_str(&status_json(&info, &extra)).unwrap();
        assert_eq!(v["firmware"]["commit"], "abc");
        assert_eq!(v["firmware"]["board"], "ebus-v5");
        assert_eq!(v["firmware"]["channel"], "beta");
        assert_eq!(v["firmware"]["dirty"], false);
        assert_eq!(v["firmware"]["time_kind"], "commit");
        assert_eq!(v["firmware"]["build_time"], 1_700_000_000u64);
        assert_eq!(v["firmware"]["signature"], "pending");
        assert_eq!(v["firmware"]["secure_version"], 0);
        assert_eq!(v["wifi"]["ssid"], "home");
        assert_eq!(v["wifi"]["ip"], "10.0.2.136");
        assert_eq!(v["config"]["address"], "ff");
        assert_eq!(v["bus"]["unanswered"], 4);
        assert_eq!(v["memory"]["heap_total"], 3000);
        assert_eq!(v["memory"]["image_size"], 1000);
        assert_eq!(v["bus"]["arbitration_delay_us"], serde_json::Value::Null);
        assert_eq!(v["password_set"], true);
    }

    #[test]
    fn signature_reports() {
        use crate::selfcheck::SignedBy;
        let mut info = StatusInfo {
            version: "1",
            commit: "c",
            build: "b",
            board: "b",
            board_id: "b",
            channel: "dev",
            dirty: false,
            build_time: 0,
            secure_version: 3,
            signature: SignatureStatus::Signed(SignedBy::from_indexes(&[1])),
            trusted_names: &["release", "test"],
            trusted_keys: &[],
            secure_boot: &SecureBootState::off(),
            chip_signed: None,
            uptime_secs: 0,
            boot_id: 0x0123_4567_89ab_cdef,
            ip: Ipv4Addr::UNSPECIFIED,
            rssi: None,
            free_heap: 0,
            heap_total: 0,
            heap_peak: 0,
            stack_total: 0,
            stack_peak: 0,
            ram_total: 0,
            image_size: None,
            slot_size: None,
            flash_size: 0,
            tx_rest_ok: None,
            config: DEFAULT,
            bus: DriverStats::default(),
            losses: Losses::default(),
            arbitration: ArbitrationStats::new(),
            log_port: 1,
            updates: Default::default(),
            rollback: Default::default(),
        };
        let extra = StatusExtra {
            ssid: None,
            password_set: false,
            authorized: false,
            session: None,
            allow_plain: true,
            button_pending_s: None,
        };
        let json = |info: &StatusInfo<'_>| -> serde_json::Value {
            serde_json::from_str(&status_json(info, &extra)).unwrap()
        };
        assert_eq!(
            json(&info)["firmware"]["signature"],
            serde_json::json!({"signed_by": ["test"]})
        );
        assert!(status_text(&info).contains("signature:  signed by test (test key only)\n"));
        assert_eq!(json(&info)["firmware"]["secure_version"], 3);
        assert!(status_text(&info).contains("secure ver: 3\n"));
        info.signature = SignatureStatus::Signed(SignedBy::from_indexes(&[0, 1]));
        assert_eq!(
            json(&info)["firmware"]["signature"],
            serde_json::json!({"signed_by": ["release", "test"]})
        );
        assert!(status_text(&info).contains("signature:  signed by release, test\n"));
        for (status, name) in [
            (SignatureStatus::Unsigned, "unsigned"),
            (SignatureStatus::Untrusted, "untrusted"),
            (SignatureStatus::Invalid, "invalid"),
            (SignatureStatus::Mismatch, "mismatch"),
            (SignatureStatus::Error, "error"),
        ] {
            info.signature = status;
            assert_eq!(json(&info)["firmware"]["signature"], name);
        }
    }

    fn extra() -> StatusExtra<'static> {
        StatusExtra {
            ssid: None,
            password_set: false,
            authorized: false,
            session: None,
            allow_plain: true,
            button_pending_s: None,
        }
    }

    pub(crate) fn base_info(secure_boot: &SecureBootState) -> StatusInfo<'_> {
        StatusInfo {
            version: "1",
            commit: "c",
            build: "b",
            board: "b",
            board_id: "b",
            channel: "dev",
            dirty: false,
            build_time: 0,
            secure_version: 0,
            signature: SignatureStatus::Unsigned,
            trusted_names: &["release"],
            trusted_keys: &[[7; 32]],
            secure_boot,
            chip_signed: None,
            uptime_secs: 0,
            boot_id: 0x0123_4567_89ab_cdef,
            ip: Ipv4Addr::UNSPECIFIED,
            rssi: None,
            free_heap: 0,
            heap_total: 0,
            heap_peak: 0,
            stack_total: 0,
            stack_peak: 0,
            ram_total: 0,
            image_size: None,
            slot_size: None,
            flash_size: 0,
            tx_rest_ok: None,
            config: DEFAULT,
            bus: DriverStats::default(),
            losses: Losses::default(),
            arbitration: ArbitrationStats::new(),
            log_port: 1,
            updates: Default::default(),
            rollback: Default::default(),
        }
    }

    #[test]
    fn boot_id_in_status() {
        let sb = SecureBootState::from_raw(&crate::secureboot::RawEfuse::BLANK);
        let mut info = base_info(&sb);
        info.boot_id = 0xabc;
        let v: serde_json::Value = serde_json::from_str(&status_json(&info, &extra())).unwrap();
        assert_eq!(v["boot_id"], "0000000000000abc");
    }

    #[test]
    fn rollback_in_status() {
        let sb = SecureBootState::from_raw(&crate::secureboot::RawEfuse::BLANK);
        let mut info = base_info(&sb);
        let v: serde_json::Value = serde_json::from_str(&status_json(&info, &extra())).unwrap();
        assert!(v["firmware"]["trial"].is_null());
        assert!(v["firmware"]["last_rollback"].is_null());
        let text = status_text(&info);
        assert!(
            !text.contains("trial:") && !text.contains("rolled back"),
            "{text}"
        );
        info.rollback = RollbackStatus {
            trial: Some(TrialStatus {
                deadline_s: 240,
                waiting_for: alloc::vec!["wifi", "ebus"],
            }),
            last_rollback: Some(LastRollback {
                build: "20261128-135114".into(),
                reason: "no eBUS signal".into(),
            }),
        };
        let text = status_text(&info);
        assert!(
            text.contains(
                "trial:      new firmware, rollback in 240 s unless wifi and ebus is seen\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("rolled back: firmware of 20261128-135114 (no eBUS signal)\n"),
            "{text}"
        );
        let v: serde_json::Value = serde_json::from_str(&status_json(&info, &extra())).unwrap();
        assert_eq!(v["firmware"]["trial"]["deadline_s"], 240);
        assert_eq!(v["firmware"]["trial"]["waiting_for"][1], "ebus");
        assert_eq!(v["firmware"]["last_rollback"]["reason"], "no eBUS signal");
    }

    #[test]
    fn updates_in_status() {
        use crate::updates::{Available, LastResult};
        let sb = SecureBootState::from_raw(&crate::secureboot::RawEfuse::BLANK);
        let mut info = base_info(&sb);
        let text = status_text(&info);
        assert!(text.contains("updates:    manual, no server\n"), "{text}");
        info.updates = UpdatesStatus {
            auto: true,
            channel: "beta".into(),
            server: "http://u.example/x".into(),
            interval_h: 12,
            last_check: Some(99),
            clock: "uptime",
            last_result: Some(LastResult::Available),
            available: Some(Available {
                version: "0.2.0".into(),
                build_time: 5,
                time_kind: "commit",
                channel: "beta".into(),
            }),
            ..Default::default()
        };
        assert!(
            status_text(&info)
                .contains("updates:    auto, http://u.example/x / beta, last: available 0.2.0\n")
        );
        let v: serde_json::Value = serde_json::from_str(&status_json(&info, &extra())).unwrap();
        let u = &v["updates"];
        assert_eq!(u["auto"], true);
        assert_eq!(u["channel"], "beta");
        assert_eq!(u["interval_h"], 12);
        assert_eq!(u["last_result"], "available");
        assert_eq!(u["last_check"], 99);
        assert_eq!(u["clock"], "uptime");
        assert_eq!(u["available"]["version"], "0.2.0");
        assert_eq!(u["last_error"], serde_json::Value::Null);
    }

    #[test]
    fn secure_boot_status() {
        use crate::secureboot::{RawEfuse, TEST_KEY_ID};
        let mut raw = RawEfuse::BLANK;
        raw.secure_boot_en = true;
        raw.key_purpose[0] = 9;
        raw.key_blocks[0] = [7; 32];
        raw.key_purpose[1] = 10;
        raw.key_blocks[1] = TEST_KEY_ID;
        raw.key_revoke[1] = true;
        raw.secure_version_bits = 0b11;
        let sb = SecureBootState::from_raw(&raw);
        let mut info = base_info(&sb);
        info.chip_signed = Some(true);
        let text = status_text(&info);
        assert!(
            text.contains("secure boot: on (keys: release, test (revoked))\n"),
            "{text}"
        );
        assert!(text.contains("eFuse secure version 2\n"));
        assert!(text.contains("image signed by a chip key: yes\n"));
        assert!(!text.contains("WARNING"));
        let v: serde_json::Value = serde_json::from_str(&status_json(&info, &extra())).unwrap();
        let s = &v["firmware"]["secure_boot"];
        assert_eq!(s["enabled"], true);
        assert_eq!(s["efuse_secure_version"], 2);
        assert_eq!(s["keys"][0]["slot"], 0);
        assert_eq!(s["keys"][0]["digest"], "07".repeat(32));
        assert_eq!(s["keys"][0]["name"], "release");
        assert_eq!(s["keys"][0]["revoked"], false);
        assert_eq!(s["keys"][1]["name"], "test");
        assert_eq!(s["keys"][1]["revoked"], true);
        assert_eq!(s["test_key"], false);
        assert_eq!(s["image_signed_by_chip_key"], true);

        // test key usable: warning
        raw.key_revoke[1] = false;
        let sb = SecureBootState::from_raw(&raw);
        let mut info = base_info(&sb);
        info.chip_signed = Some(false);
        let text = status_text(&info);
        assert!(text.contains("WARNING: Secure Boot is on and the public test key"));
        assert!(text.contains("NO (the bootloader would refuse"));
        let v: serde_json::Value = serde_json::from_str(&status_json(&info, &extra())).unwrap();
        assert_eq!(v["firmware"]["secure_boot"]["test_key"], true);
    }

    #[test]
    fn secure_boot_off_status() {
        let sb = SecureBootState::off();
        let info = base_info(&sb);
        assert!(status_text(&info).contains("secure boot: off\n"));
        let v: serde_json::Value = serde_json::from_str(&status_json(&info, &extra())).unwrap();
        let s = &v["firmware"]["secure_boot"];
        assert_eq!(s["enabled"], false);
        assert_eq!(s["keys"], serde_json::json!([]));
        assert_eq!(s["efuse_secure_version"], 0);
        assert_eq!(s["image_signed_by_chip_key"], serde_json::Value::Null);
    }
}
