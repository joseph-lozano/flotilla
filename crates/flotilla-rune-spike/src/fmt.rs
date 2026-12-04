//! Display strings, as `flotilla-app/src/fmt.rs` has them. The spike has no chrono, so times
//! are RFC 3339 UTC (`2026-10-30T12:00:00Z`) and older dates read in UTC.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `2026-10-30T12:00:00Z` (or with fractional seconds) to Unix milliseconds.
pub fn iso_to_ms(s: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, se) = (n(11..13)?, n(14..16)?, n(17..19)?);
    Some(((days_from_civil(y, mo, d) * 24 + h) * 60 + mi) * 60_000 + se * 1000)
}

pub fn ms_to_iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "now", "3m", "1h", "yday", "12d", then a date.
pub fn ago(ms: i64, now_ms: i64) -> String {
    let secs = (now_ms - ms).max(0) / 1000;
    match secs {
        0..60 => "now".into(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        86_400..172_800 => "yday".into(),
        172_800..2_592_000 => format!("{}d", secs / 86_400),
        _ => {
            let (_, m, d) = civil_from_days(ms.div_euclid(86_400_000));
            format!("{} {d}", MONTHS[(m - 1) as usize])
        }
    }
}

/// `ago` as a phrase: "just now", "5m ago", "yesterday", "Oct 3".
pub fn ago_phrase(ms: i64, now_ms: i64) -> String {
    match ago(ms, now_ms).as_str() {
        "now" => "just now".into(),
        "yday" => "yesterday".into(),
        s if s.ends_with(['m', 'h', 'd']) && s.starts_with(|c: char| c.is_ascii_digit()) => {
            format!("{s} ago")
        }
        s => s.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_round_trip_and_read_as_phrases() {
        let t = "2026-10-30T12:34:56Z";
        let ms = iso_to_ms(t).unwrap();
        assert_eq!(ms_to_iso(ms), t);
        assert_eq!(ms_to_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(ago_phrase(ms, ms + 30_000), "just now");
        assert_eq!(ago_phrase(ms, ms + 5 * 60_000), "5m ago");
        assert_eq!(ago_phrase(ms, ms + 30 * 3_600_000), "yesterday");
        assert_eq!(ago_phrase(ms, ms + 40 * 86_400_000), "Oct 30");
    }
}
