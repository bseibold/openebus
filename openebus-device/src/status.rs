//! The status page (`GET /`).

use alloc::format;
use alloc::string::String;
use core::fmt::Write as _;
use core::net::Ipv4Addr;

use openebus_api::Config;

use crate::driver::DriverStats;
use crate::timing::{ArbitrationStats, T_VMAX_US, T_ZMIN_US};

/// Everything shown on the status page.
pub struct StatusInfo<'a> {
    pub version: &'a str,
    /// Git commit of the build (`-dirty` for uncommitted changes).
    pub commit: &'a str,
    /// Build ID (build time).
    pub build: &'a str,
    pub board: &'a str,
    pub uptime_secs: u64,
    pub ip: Ipv4Addr,
    pub rssi: Option<i8>,
    pub free_heap: usize,
    pub config: Config,
    pub bus: DriverStats,
    pub arbitration: ArbitrationStats,
    pub log_port: u16,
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
         commit:     {commit}\n\
         build:      {build}\n\
         board:      {board}\n\
         uptime:     {d}d {h:02}:{m:02}:{sec:02}\n\
         ip:         {ip}\n\
         rssi:       {rssi}\n\
         free heap:  {heap} bytes\n\
         \n\
         address:    {address:02x}\n\
         sending:    {tx}\n\
         lockout:    {lockout}\n\
         retries:    {retries}\n\
         \n\
         eBUS bytes received:   {bytes}\n\
         telegrams decoded:     {decoded}\n\
         telegrams unanswered:  {unanswered}\n\
         telegrams failed:      {failed}\n\
         receive errors:        {rx_errors}\n\
         sent ok / failed:      {sent_ok} / {sent_failed}\n\
         arbitrations:          {attempts} ({missed} SYNs missed)\n\
         arbitration delay:     {delay}\n\
         \n\
         api:    ws://{ip}/ws\n\
         log:    nc {ip} {log_port}\n\
         update: http://{ip}/update\n",
        version = info.version,
        commit = info.commit,
        build = info.build,
        board = info.board,
        d = uptime / 86400,
        h = uptime / 3600 % 24,
        m = uptime / 60 % 60,
        sec = uptime % 60,
        ip = info.ip,
        heap = info.free_heap,
        address = config.address.0,
        tx = if config.tx_enabled {
            "enabled"
        } else {
            "disabled"
        },
        lockout = config.lockout,
        retries = config.retries,
        bytes = bus.bytes,
        decoded = bus.decoded,
        unanswered = bus.unanswered,
        failed = bus.failed,
        rx_errors = bus.rx_errors,
        sent_ok = bus.sent_ok,
        sent_failed = bus.sent_failed,
        attempts = info.arbitration.attempts,
        missed = info.arbitration.missed,
        log_port = info.log_port,
    );
    s
}

/// What the periodic status line in the log shows.
pub struct StatusLine {
    pub uptime_secs: u64,
    /// `None` while WiFi is not connected (e.g. during setup).
    pub ip: Option<Ipv4Addr>,
    pub rssi: Option<i8>,
    pub free_heap: usize,
    pub bus: DriverStats,
    /// eBUS bytes received since the previous line; 0 means no bus signal.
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
    let signal = if info.new_bytes == 0 {
        String::from("eBUS no signal")
    } else {
        let per_min = u64::from(info.new_bytes) * 60 / interval_secs.max(1);
        format!("eBUS {per_min} bytes/min")
    };
    let bus = &info.bus;
    format!(
        "status: up {d}d {h:02}:{m:02}:{sec:02}, {wifi}, heap {heap} B, {signal}, \
         {decoded} telegrams, {unanswered} unanswered, {failed} failed, {rx_errors} rx errors, \
         sent {sent_ok} ok / {sent_failed} failed",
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
    )
}

#[cfg(test)]
mod tests {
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
            uptime_secs: 90061, // 1d 01:01:01
            ip: Ipv4Addr::new(192, 168, 1, 50),
            rssi: Some(-61),
            free_heap: 1234,
            config: DEFAULT,
            bus: DriverStats {
                decoded: 5,
                ..Default::default()
            },
            arbitration,
            log_port: 3333,
        };
        let text = status_text(&info);
        for expected in [
            "openebus-firmware 1.2.3\n",
            "commit:     63e1e97a-dirty\n",
            "build:      20261122-121530\n",
            "uptime:     1d 01:01:01\n",
            "rssi:       -61 dBm\n",
            "address:    ff\n",
            "sending:    disabled\n",
            "telegrams decoded:     5\n",
            "arbitration delay:     4320 … 4320 µs (target 4300 … 4360)\n",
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
            uptime_secs: 0,
            ip: Ipv4Addr::UNSPECIFIED,
            rssi: None,
            free_heap: 0,
            config: DEFAULT,
            bus: DriverStats::default(),
            arbitration: ArbitrationStats::new(),
            log_port: 1,
        };
        let text = status_text(&info);
        assert!(text.contains("rssi:       -\n"));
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
                ..Default::default()
            },
            new_bytes: 1520,
        };
        assert_eq!(
            status_line(&info, 60),
            "status: up 0d 01:02:03, wifi 10.0.2.136 -61 dBm, heap 23456 B, \
             eBUS 1520 bytes/min, 84 telegrams, 0 unanswered, 0 failed, 0 rx errors, \
             sent 0 ok / 0 failed"
        );
        info.ip = None;
        info.new_bytes = 0;
        let text = status_line(&info, 60);
        assert!(text.contains("wifi not connected, "), "{text}");
        assert!(text.contains("eBUS no signal, "), "{text}");
    }
}
