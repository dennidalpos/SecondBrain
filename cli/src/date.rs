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
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let day = from_days(secs.div_euclid(86_400)).replace('-', "");
    let t = secs.rem_euclid(86_400);
    format!("{day}-{:02}{:02}{:02}", t / 3600, t % 3600 / 60, t % 60)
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
    use super::{from_days, without_leading_date};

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
