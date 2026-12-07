//! UTC timestamps without external crates.
//!
//! Profiles record a `lastPlayed` value, GDK install records carry `validatedUtc`, and the
//! console logger prefixes lines with a timestamp. `std` only exposes the system clock as a
//! duration since the Unix epoch, so the civil-date conversion (Howard Hinnant's `civil_from_days`)
//! lives here.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch, UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Timestamp {
    seconds: i64,
}

impl Timestamp {
    /// The Unix epoch (`1970-01-01T00:00:00Z`).
    pub const EPOCH: Timestamp = Timestamp { seconds: 0 };

    pub fn from_seconds(seconds: i64) -> Self {
        Timestamp { seconds }
    }

    /// Current wall clock time. A clock set before 1970 is clamped to the epoch.
    pub fn now() -> Self {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => Timestamp {
                seconds: duration.as_secs() as i64,
            },
            Err(error) => {
                let seconds = error.duration().as_secs() as i64;
                Timestamp { seconds: -seconds }
            }
        }
    }

    pub fn seconds(&self) -> i64 {
        self.seconds
    }

    /// ISO-8601 with second precision and a `Z` suffix, e.g. `2026-12-07T11:47:24Z`.
    pub fn to_iso8601(&self) -> String {
        let (year, month, day, hour, minute, second) = self.civil();
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    }

    /// Compact form for log lines, e.g. `2026-12-07 11:47:24`.
    pub fn to_log_stamp(&self) -> String {
        let (year, month, day, hour, minute, second) = self.civil();
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
    }

    /// Parses the ISO-8601 form written by [`Timestamp::to_iso8601`]. Returns `None` for any
    /// other layout so malformed records are treated as "no timestamp".
    pub fn parse_iso8601(text: &str) -> Option<Timestamp> {
        let bytes = text.as_bytes();
        if bytes.len() != 20
            || bytes[4] != b'-'
            || bytes[7] != b'-'
            || bytes[10] != b'T'
            || bytes[13] != b':'
            || bytes[16] != b':'
            || bytes[19] != b'Z'
        {
            return None;
        }
        let number =
            |range: std::ops::Range<usize>| -> Option<i64> { text.get(range)?.parse::<i64>().ok() };
        let year = number(0..4)?;
        let month = number(5..7)?;
        let day = number(8..10)?;
        let hour = number(11..13)?;
        let minute = number(14..16)?;
        let second = number(17..19)?;
        if !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || minute > 59
            || second > 60
        {
            return None;
        }
        Some(Timestamp {
            seconds: days_from_civil(year, month, day) * 86_400
                + hour * 3600
                + minute * 60
                + second,
        })
    }

    /// `(year, month, day, hour, minute, second)` in UTC.
    fn civil(&self) -> (i64, u32, u32, u32, u32, u32) {
        let days = self.seconds.div_euclid(86_400);
        let remainder = self.seconds.rem_euclid(86_400);
        let hour = (remainder / 3600) as u32;
        let minute = ((remainder % 3600) / 60) as u32;
        let second = (remainder % 60) as u32;
        let (year, month, day) = civil_from_days(days);
        (year, month, day, hour, minute, second)
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_iso8601())
    }
}

/// Days since 1970-01-01 to a civil date (algorithm from Howard Hinnant's date library).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097; // [0, 146096]
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_piece = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_piece + 2) / 5 + 1) as u32;
    let month = (if month_piece < 10 {
        month_piece + 3
    } else {
        month_piece - 9
    }) as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

/// Civil date to days since 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_formats() {
        assert_eq!(Timestamp::EPOCH.to_iso8601(), "1970-01-01T00:00:00Z");
        assert_eq!(Timestamp::EPOCH.to_log_stamp(), "1970-01-01 00:00:00");
    }

    #[test]
    fn known_dates() {
        // 2026-12-07T11:47:24Z - checked against the civil-date algorithm both ways.
        let stamp = Timestamp::parse_iso8601("2026-12-07T11:47:24Z").unwrap();
        assert_eq!(stamp.seconds(), 1_796_644_044);
        assert_eq!(
            Timestamp::from_seconds(stamp.seconds()).to_iso8601(),
            "2026-12-07T11:47:24Z"
        );

        // Leap day.
        let stamp = Timestamp::parse_iso8601("2024-02-29T23:59:59Z").unwrap();
        assert_eq!(stamp.to_iso8601(), "2024-02-29T23:59:59Z");

        // Year 2000 leap day.
        let stamp = Timestamp::parse_iso8601("2000-02-29T00:00:00Z").unwrap();
        assert_eq!(stamp.to_iso8601(), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn round_trips_and_rejects_other_formats() {
        for text in [
            "1999-12-31T23:59:59Z",
            "2026-01-01T00:00:00Z",
            "2038-01-19T03:14:07Z",
            "1969-07-20T20:17:40Z",
        ] {
            let stamp = Timestamp::parse_iso8601(text).expect(text);
            assert_eq!(stamp.to_iso8601(), text);
        }
        for bad in [
            "2026-12-07 11:47:24",
            "2026-12-07T11:47:24",
            "x",
            "9999-99-99T99:99:99Z",
        ] {
            assert!(
                Timestamp::parse_iso8601(bad).is_none(),
                "expected {bad:?} to fail"
            );
        }
    }

    #[test]
    fn negative_times_round_trip() {
        let stamp = Timestamp::from_seconds(-86_400);
        assert_eq!(stamp.to_iso8601(), "1969-12-31T00:00:00Z");
        assert_eq!(
            Timestamp::parse_iso8601("1969-12-31T00:00:00Z").unwrap(),
            stamp
        );
    }

    #[test]
    fn ordering_is_chronological() {
        let earlier = Timestamp::from_seconds(100);
        let later = Timestamp::from_seconds(200);
        assert!(earlier < later);
    }
}
