//! Calendar times of milliseconds since the epoch.

/// Calendar time of milliseconds since the epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
    /// 1 = Monday .. 7 = Sunday
    pub weekday: i64,
}

pub fn civil(ms: i64) -> Civil {
    let secs = ms.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil from days (H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    Civil {
        year: y,
        month: m,
        day: d,
        hour: rest / 3600,
        minute: rest / 60 % 60,
        second: rest % 60,
        weekday: (days + 3).rem_euclid(7) + 1, // 1970-01-01 was a Thursday
    }
}

/// `YYYY-MM-DD HH:MM:SS` (UTC) of milliseconds since the epoch.
const HOUR: i64 = 3_600_000;

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Start and end (UTC, ms) of summer time in the EU in `year`: from the last
/// Sunday of March to the last Sunday of October, each at 01:00 UTC.
fn eu_summer_time(year: i64) -> (i64, i64) {
    let last_sunday = |month: u32| {
        let d = days_from_civil(year, month, 31);
        d - (d + 4).rem_euclid(7) // 1970-01-01 was a Thursday
    };
    (
        last_sunday(3) * 86_400_000 + HOUR,
        last_sunday(10) * 86_400_000 + HOUR,
    )
}

/// The offset of Central European time (CET/CEST) from UTC at `utc`
/// (milliseconds since the epoch), in milliseconds.
pub fn central_europe_offset(utc: i64) -> i64 {
    let year = 1970 + utc.div_euclid(31_556_952_000); // close enough: summer time is far from new year
    let (start, end) = eu_summer_time(year);
    if (start..end).contains(&utc) {
        2 * HOUR
    } else {
        HOUR
    }
}

pub fn format(ms: i64) -> String {
    let c = civil(ms);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format(0), "1970-01-01 00:00:00");
        assert_eq!(format(1_794_632_813_089), "2026-11-14 05:06:53");
        assert_eq!(format(951_782_400_000), "2000-02-29 00:00:00");
        assert_eq!(civil(1_794_632_813_089).weekday, 6); // a Saturday
        assert_eq!(civil(0).weekday, 4);
    }

    #[test]
    fn central_europe_offsets() {
        // UTC times as ms since the epoch
        let u = |y: i64, mo: u32, d: u32, h: i64, mi: i64| {
            days_from_civil(y, mo, d) * 86_400_000 + h * HOUR + mi * 60_000
        };
        assert_eq!(central_europe_offset(u(2026, 11, 21, 18, 0)), HOUR);
        assert_eq!(central_europe_offset(u(2026, 7, 1, 12, 0)), 2 * HOUR);
        // 2026: summer time from 29 March to 25 October, at 01:00 UTC
        assert_eq!(central_europe_offset(u(2026, 3, 29, 0, 59)), HOUR);
        assert_eq!(central_europe_offset(u(2026, 3, 29, 1, 0)), 2 * HOUR);
        assert_eq!(central_europe_offset(u(2026, 10, 25, 0, 59)), 2 * HOUR);
        assert_eq!(central_europe_offset(u(2026, 10, 25, 1, 0)), HOUR);
    }
}
