//! Time and formatting helpers shared by the server, exporters and tests.

use std::time::{SystemTime, UNIX_EPOCH};

/// Current wall-clock time in milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as i64,
        Err(error) => -(error.duration().as_millis() as i64),
    }
}

/// Converts days since 1970-01-01 into a proleptic Gregorian `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Splits epoch milliseconds into `(year, month, day, hour, minute, second, millis)` in UTC.
fn utc_parts(ms: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let day_ms = 86_400_000;
    let days = ms.div_euclid(day_ms);
    let rem = ms.rem_euclid(day_ms);
    let (year, month, day) = civil_from_days(days);
    let hour = (rem / 3_600_000) as u32;
    let minute = (rem % 3_600_000 / 60_000) as u32;
    let second = (rem % 60_000 / 1_000) as u32;
    let millis = (rem % 1_000) as u32;
    (year, month, day, hour, minute, second, millis)
}

/// Formats epoch milliseconds as a UTC RFC 3339 timestamp with millisecond precision.
pub(crate) fn rfc3339_ms(ms: i64) -> String {
    let (year, month, day, hour, minute, second, millis) = utc_parts(ms);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Compact UTC timestamp for export filenames (`YYYYMMDD-HHMMSS`).
pub(crate) fn compact_timestamp(ms: i64) -> String {
    let (year, month, day, hour, minute, second, _) = utc_parts(ms);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// Formats a large count compactly (`999`, `1.23k`, `52.80k`, `1.15B`).
#[cfg(test)]
pub(crate) fn count(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_string();
    }
    let v = value.max(0.0);
    if v < 1_000.0 {
        if v.fract() < 0.05 {
            format!("{v:.0}")
        } else {
            format!("{v:.1}")
        }
    } else if v < 1_000_000.0 {
        format!("{:.2}k", v / 1_000.0)
    } else if v < 1_000_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else {
        format!("{:.2}B", v / 1_000_000_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_compact() {
        assert_eq!(count(0.0), "0");
        assert_eq!(count(12.4), "12.4");
        assert_eq!(count(999.0), "999");
        assert_eq!(count(1_234.0), "1.23k");
        assert_eq!(count(52_802.0), "52.80k");
        assert_eq!(count(1_154_160_778.0), "1.15B");
        assert_eq!(count(f64::NAN), "—");
    }

    #[test]
    fn timestamps_are_rfc3339_utc() {
        assert_eq!(rfc3339_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339_ms(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert_eq!(rfc3339_ms(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(compact_timestamp(1_700_000_000_123), "20231114-221320");
    }
}
