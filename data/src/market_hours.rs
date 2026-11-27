//! Summer time of the markets the session tools follow: New York (second Sunday of March 02:00
//! local to the first Sunday of November 02:00 local) and London (last Sunday of March to the
//! last Sunday of October, 01:00 UTC).

use chrono::{Datelike, NaiveDate, Weekday};

const HOUR_MS: i64 = 3_600_000;

fn year_of(utc_ms: i64) -> Option<i32> {
    chrono::DateTime::from_timestamp_millis(utc_ms).map(|t| t.year())
}

fn nth_sunday(year: i32, month: u32, n: u32) -> Option<NaiveDate> {
    NaiveDate::from_weekday_of_month_opt(year, month, Weekday::Sun, n as u8)
}

fn last_sunday(year: i32, month: u32) -> Option<NaiveDate> {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    let last = next.pred_opt()?;
    let back = last.weekday().num_days_from_sunday() as i64;
    last.checked_sub_signed(chrono::TimeDelta::days(back))
}

fn ms(date: NaiveDate, utc_hour: u32) -> Option<i64> {
    Some(
        date.and_hms_opt(utc_hour, 0, 0)?
            .and_utc()
            .timestamp_millis(),
    )
}

/// New York is on summer time (EDT, UTC-4).
pub fn new_york_dst(utc_ms: i64) -> bool {
    let Some(year) = year_of(utc_ms) else {
        return false;
    };
    // 02:00 EST = 07:00 UTC; 02:00 EDT = 06:00 UTC
    match (
        nth_sunday(year, 3, 2).and_then(|d| ms(d, 7)),
        nth_sunday(year, 11, 1).and_then(|d| ms(d, 6)),
    ) {
        (Some(start), Some(end)) => utc_ms >= start && utc_ms < end,
        _ => false,
    }
}

/// London is on summer time (BST, UTC+1).
pub fn london_dst(utc_ms: i64) -> bool {
    let Some(year) = year_of(utc_ms) else {
        return false;
    };
    match (
        last_sunday(year, 3).and_then(|d| ms(d, 1)),
        last_sunday(year, 10).and_then(|d| ms(d, 1)),
    ) {
        (Some(start), Some(end)) => utc_ms >= start && utc_ms < end,
        _ => false,
    }
}

/// New York local time (ms, as if it were UTC) of a UTC time.
pub fn new_york_local(utc_ms: i64) -> i64 {
    utc_ms - if new_york_dst(utc_ms) { 4 } else { 5 } * HOUR_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32) -> i64 {
        ms(NaiveDate::from_ymd_opt(y, m, d).unwrap(), h).unwrap()
    }

    #[test]
    fn new_york() {
        // 2026: 8 March - 1 November
        assert!(!new_york_dst(at(2026, 3, 8, 6)));
        assert!(new_york_dst(at(2026, 3, 8, 7)));
        assert!(new_york_dst(at(2026, 10, 31, 12)));
        assert!(!new_york_dst(at(2026, 11, 1, 6)));
        assert!(!new_york_dst(at(2026, 11, 18, 12)));
        assert_eq!(new_york_local(at(2026, 11, 18, 14)), at(2026, 11, 18, 9));
        assert_eq!(new_york_local(at(2026, 7, 1, 14)), at(2026, 7, 1, 10));
    }

    #[test]
    fn london() {
        // 2026: 29 March - 25 October
        assert!(!london_dst(at(2026, 3, 29, 0)));
        assert!(london_dst(at(2026, 3, 29, 1)));
        assert!(london_dst(at(2026, 10, 25, 0)));
        assert!(!london_dst(at(2026, 10, 25, 1)));
    }
}
