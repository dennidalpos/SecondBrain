//! Calendar dates without a date library: today's UTC date as YYYY-MM-DD.

use std::time::{SystemTime, UNIX_EPOCH};

/// Today's date in UTC, formatted as YYYY-MM-DD.
pub fn today() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    from_days(secs.div_euclid(86_400))
}

/// Days from 1970-01-01 to today in UTC.
pub fn today_days() -> i64 {
    (now_secs() / 86_400) as i64
}

/// Seconds since 1970-01-01 UTC.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The current UTC time as YYYYMMDD-HHMMSS, for branch and log names.
pub fn stamp() -> String {
    stamp_at(now_secs())
}

/// The UTC time `secs` after 1970-01-01 as YYYYMMDD-HHMMSS.
pub(crate) fn stamp_at(secs: u64) -> String {
    let secs = secs as i64;
    let day = from_days(secs.div_euclid(86_400)).replace('-', "");
    let t = secs.rem_euclid(86_400);
    format!("{day}-{:02}{:02}{:02}", t / 3600, t % 3600 / 60, t % 60)
}

/// Whether `text` is a time as [`stamp`] writes it. Two such texts compare like their times.
pub(crate) fn is_stamp(text: &str) -> bool {
    let part = |range: std::ops::Range<usize>| {
        text.get(range)
            .filter(|part| part.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|part| part.parse::<u32>().ok())
    };
    text.len() == 15
        && text.as_bytes()[8] == b'-'
        && part(0..4).is_some_and(|year| year >= 1970)
        && part(4..6).is_some_and(|month| (1..=12).contains(&month))
        && part(6..8).is_some_and(|day| (1..=31).contains(&day))
        && part(9..11).is_some_and(|hour| hour < 24)
        && part(11..13).is_some_and(|minute| minute < 60)
        && part(13..15).is_some_and(|second| second < 60)
}

/// Whether `text` is written as a date, YYYY-MM-DD.
pub fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
}

/// Converts days since 1970-01-01 to YYYY-MM-DD (proleptic Gregorian calendar).
pub fn from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `text` without a leading `YYYY-MM-DD:` that names `day` (days since 1970-01-01) or the day
/// before or after it, which is how a local date can differ from the UTC one.
pub fn without_leading_date(text: &str, day: i64) -> &str {
    (day - 1..=day + 1)
        .find_map(|d| text.strip_prefix(&from_days(d))?.strip_prefix(':'))
        .map_or(text, str::trim_start)
}

#[cfg(test)]
mod tests {
    use super::{from_days, is_stamp, stamp, stamp_at, without_leading_date};

    #[test]
    fn stamps_are_recognized() {
        assert_eq!(stamp_at(0), "19700101-000000");
        assert_eq!(stamp_at(1_709_210_096), "20240229-123456");
        assert!(is_stamp(&stamp()) && is_stamp("20240229-123456"));
        for text in [
            "",
            "00000000-000000",
            "20241301-000000",
            "20240100-000000",
            "20240101-240000",
            "20240101 000000",
            "2024010a-000000",
            "20240101-0000000",
            "2024-01-01",
            "2024010\u{e9}-00000",
        ] {
            assert!(!is_stamp(text), "{text}");
        }
    }

    #[test]
    fn known_dates() {
        assert_eq!(from_days(0), "1970-01-01");
        assert_eq!(from_days(18_993), "2022-01-01");
        assert_eq!(from_days(19_782), "2024-02-29");
        assert_eq!(from_days(-1), "1969-12-31");
    }

    #[test]
    fn a_leading_date_within_a_day_is_dropped() {
        // 2024-02-29, so the day after is in another month.
        let leap = 19_782;
        for text in [
            "2024-02-28: Use SQLite",
            "2024-02-29: Use SQLite",
            "2024-03-01: Use SQLite",
            "2024-02-29:Use SQLite",
        ] {
            assert_eq!(without_leading_date(text, leap), "Use SQLite", "{text}");
        }
        // 2022-01-01, so the day before is in another year.
        let new_year = 18_993;
        assert_eq!(without_leading_date("2021-12-31: Old", new_year), "Old");
        assert_eq!(without_leading_date("2022-01-02: New", new_year), "New");
        assert_eq!(without_leading_date("2021-12-31:", new_year), "");
    }

    #[test]
    fn any_other_start_stays() {
        for text in [
            "Use SQLite",
            "2024-02-27: two days before",
            "2024-03-02: two days after",
            "2023-02-28: another year",
            "2024-02-30: not a date",
            "2024-2-29: not an ISO date",
            "2024-02-29 without a colon",
            "2024-02-29 : colon after a space",
            "2024-02-29",
            "Since 2024-02-29: not at the start",
            "\u{e8} 2024-02-29: accented",
            "",
        ] {
            assert_eq!(without_leading_date(text, 19_782), text);
        }
        // Only the first date is dropped.
        assert_eq!(
            without_leading_date("2024-02-29: 2024-02-28: Twice", 19_782),
            "2024-02-28: Twice"
        );
    }
}
