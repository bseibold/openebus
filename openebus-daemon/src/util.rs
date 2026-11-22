//! Small helpers: times and hex.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

/// Milliseconds since the epoch.
pub fn millis(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

/// Days since 1970-01-01 (proleptic Gregorian calendar).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Parses `YYYY-MM-DD`, `YYYY-MM-DD HH:MM[:SS]` or `YYYY-MM-DDTHH:MM[:SS][Z]`
/// as UTC; returns milliseconds since the epoch.
pub fn parse_utc(s: &str) -> Result<i64> {
    let s = s.trim().trim_end_matches('Z');
    let (date, time) = s.split_once(['T', ' ']).unwrap_or((s, "00:00:00"));
    let num = |p: Option<&str>| -> Result<u32> {
        p.with_context(|| format!("incomplete time: {s}"))?
            .parse::<u32>()
            .with_context(|| format!("not a time: {s}"))
    };
    let mut d = date.split('-');
    let (y, mo, day) = (num(d.next())?, num(d.next())?, num(d.next())?);
    let mut t = time.split(':');
    let (h, mi) = (num(t.next())?, num(t.next())?);
    let sec = t.next().map_or(Ok(0), |x| num(Some(x)))?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&day) || h > 23 || mi > 59 || sec > 59 {
        bail!("not a valid time: {s}");
    }
    let days = days_from_civil(y as i64, mo, day);
    Ok((days * 86_400 + (h * 3600 + mi * 60 + sec) as i64) * 1000)
}

/// Hex string to bytes.
pub fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Bytes as hex string.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(parse_utc("1970-01-02").unwrap(), 86_400_000);
        assert_eq!(parse_utc("2026-11-14 05:06:53").unwrap(), 1_794_632_813_000);
        assert_eq!(
            parse_utc("2026-11-14T05:06:53Z").unwrap(),
            1_794_632_813_000
        );
        assert_eq!(parse_utc("2026-11-14T05:06").unwrap(), 1_794_632_760_000);
        assert!(parse_utc("2026-13-14").is_err());
        assert!(parse_utc("yesterday").is_err());
    }
}
