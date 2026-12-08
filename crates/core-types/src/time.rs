//! UTC instants as milliseconds since the Unix epoch, plus the calendar conversions every wire
//! format needs (RFC 3339 for JMAP and SMTP `HOLDUNTIL`, civil dates for IMAP and queries).

use serde::{Deserialize, Serialize};

const MILLIS_PER_DAY: i64 = 86_400_000;

/// A UTC instant, in milliseconds since 1970-01-01T00:00:00Z.
///
/// Kept as a bare integer so it serialises compactly and identically on every frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UtcTimestamp(i64);

/// A proleptic Gregorian date and wall-clock time (no zone attached).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDateTime {
    pub year: i64,
    /// 1–12.
    pub month: u32,
    /// 1–31.
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl UtcTimestamp {
    /// The instant `millis` milliseconds after the epoch (negative is before it).
    #[must_use]
    pub const fn from_millis(millis: i64) -> Self {
        Self(millis)
    }

    /// The instant `secs` seconds after the epoch, saturating at the representable range.
    #[must_use]
    pub const fn from_unix_seconds(secs: i64) -> Self {
        Self(secs.saturating_mul(1000))
    }

    /// Milliseconds since the epoch.
    #[must_use]
    pub const fn as_millis(self) -> i64 {
        self.0
    }

    /// Whole seconds since the epoch (rounded toward negative infinity).
    #[must_use]
    pub const fn as_unix_seconds(self) -> i64 {
        self.0.div_euclid(1000)
    }

    /// This instant moved by `millis` (saturating, never overflowing).
    #[must_use]
    pub const fn saturating_add_millis(self, millis: i64) -> Self {
        Self(self.0.saturating_add(millis))
    }

    /// The instant at which a clock `utc_offset_minutes` ahead of UTC shows `civil`.
    ///
    /// `None` for an impossible date or time, or a year outside 1–9999.
    #[must_use]
    pub fn from_civil(civil: CivilDateTime, utc_offset_minutes: i32) -> Option<Self> {
        let CivilDateTime { year, month, day, hour, minute, second } = civil;
        let valid = (1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && day >= 1
            && day <= days_in_month(year, month)
            && hour < 24
            && minute < 60
            && second < 61; // a leap second is folded onto the next one
        if !valid {
            return None;
        }
        let secs_of_day = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
        let millis = days_from_civil(year, month, day) * MILLIS_PER_DAY + secs_of_day * 1000
            - i64::from(utc_offset_minutes) * 60_000;
        Some(Self(millis))
    }

    /// The UTC calendar date and time of this instant (milliseconds dropped).
    #[must_use]
    pub const fn to_civil(self) -> CivilDateTime {
        let days = self.0.div_euclid(MILLIS_PER_DAY);
        let secs = self.0.rem_euclid(MILLIS_PER_DAY) / 1000;
        let (year, month, day) = civil_from_days(days);
        // `secs` < 86 400, so every cast below is lossless.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (hour, minute, second) = ((secs / 3600) as u32, ((secs % 3600) / 60) as u32, (secs % 60) as u32);
        CivilDateTime { year, month, day, hour, minute, second }
    }

    /// RFC 3339 in UTC with second precision: `2026-12-09T01:00:00Z`.
    #[must_use]
    pub fn to_rfc3339(self) -> String {
        let c = self.to_civil();
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", c.year, c.month, c.day, c.hour, c.minute, c.second)
    }

    /// Parses RFC 3339 `date-time` (`Z` or `±hh:mm`, optional fractional seconds).
    #[must_use]
    pub fn parse_rfc3339(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() < 20 || b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') || b.get(13) != Some(&b':') {
            return None;
        }
        if !matches!(b.get(10), Some(b'T' | b't' | b' ')) || b.get(16) != Some(&b':') {
            return None;
        }
        let civil = CivilDateTime {
            year: i64::from(digits(s, 0, 4)?),
            month: digits(s, 5, 2)?,
            day: digits(s, 8, 2)?,
            hour: digits(s, 11, 2)?,
            minute: digits(s, 14, 2)?,
            second: digits(s, 17, 2)?,
        };
        let mut rest = s.get(19..)?;
        let mut millis = 0_i64;
        if let Some(frac) = rest.strip_prefix('.') {
            let end = frac.bytes().position(|c| !c.is_ascii_digit()).unwrap_or(frac.len());
            if end == 0 {
                return None;
            }
            let digits3: String = frac.get(..end)?.chars().chain("000".chars()).take(3).collect();
            millis = digits3.parse().ok()?;
            rest = frac.get(end..)?;
        }
        let offset = match rest {
            "Z" | "z" => 0,
            _ => {
                let sign = match rest.as_bytes().first() {
                    Some(b'+') => 1,
                    Some(b'-') => -1,
                    _ => return None,
                };
                if rest.len() != 6 || rest.as_bytes().get(3) != Some(&b':') {
                    return None;
                }
                let h = i32::try_from(digits(rest, 1, 2)?).ok()?;
                let m = i32::try_from(digits(rest, 4, 2)?).ok()?;
                if h > 23 || m > 59 {
                    return None;
                }
                sign * (h * 60 + m)
            }
        };
        Self::from_civil(civil, offset).map(|t| t.saturating_add_millis(millis))
    }
}

/// `len` ASCII digits of `s` starting at byte `at`.
fn digits(s: &str, at: usize, len: usize) -> Option<u32> {
    let part = s.get(at..at + len)?;
    if part.bytes().all(|c| c.is_ascii_digit()) { part.parse().ok() } else { None }
}

const fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// Days in a month of a year (`month` 1–12).
#[must_use]
pub const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
const fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The inverse of [`days_from_civil`].
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // month/day are tiny and positive
const fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_saturates_instead_of_overflowing() {
        let t = UtcTimestamp::from_millis(i64::MAX - 1);
        assert_eq!(t.saturating_add_millis(10).as_millis(), i64::MAX);
        assert_eq!(UtcTimestamp::from_unix_seconds(i64::MAX).as_millis(), i64::MAX);
    }

    #[test]
    fn seconds_round_down() {
        assert_eq!(UtcTimestamp::from_millis(1_999).as_unix_seconds(), 1);
        assert_eq!(UtcTimestamp::from_millis(-1).as_unix_seconds(), -1);
    }

    #[test]
    fn rfc3339_round_trips_and_honours_offsets() {
        let t = UtcTimestamp::parse_rfc3339("2026-12-09T08:00:00+07:00").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-12-09T01:00:00Z");
        assert_eq!(UtcTimestamp::parse_rfc3339("1970-01-01T00:00:00Z"), Some(UtcTimestamp::from_millis(0)));
        assert_eq!(UtcTimestamp::parse_rfc3339("1970-01-01T00:00:01.5Z"), Some(UtcTimestamp::from_millis(1500)));
        assert_eq!(UtcTimestamp::parse_rfc3339("2024-02-29T23:59:59-00:30").unwrap().to_rfc3339(), "2024-03-01T00:29:59Z");
    }

    #[test]
    fn rfc3339_rejects_garbage_without_panicking() {
        for bad in [
            "",
            "2026-13-01T00:00:00Z",
            "2026-02-30T00:00:00Z",
            "2026-01-01T24:00:00Z",
            "2026-01-01T00:00:00",
            "2026-01-01T00:00:00+7",
            "2026-01-01T00:00:00.Z",
            "２０２６-01-01T00:00:00Z",
            "2026-01-01X00:00:00Z",
        ] {
            assert_eq!(UtcTimestamp::parse_rfc3339(bad), None, "{bad}");
        }
    }

    #[test]
    fn civil_conversion_is_its_own_inverse_over_a_wide_range() {
        for days in (-719_000_i64..2_900_000).step_by(997) {
            let t = UtcTimestamp::from_millis(days * MILLIS_PER_DAY + 3_723_000);
            let c = t.to_civil();
            assert_eq!(UtcTimestamp::from_civil(c, 0), Some(t), "{c:?}");
        }
    }
}
