//! IMAP date formats: `INTERNALDATE` (`"17-Jul-1996 02:44:25 -0700"`) and `SEARCH` dates
//! (`1-Feb-1994`).

use vietmail_core_types::{CivilDateTime, UtcTimestamp};

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Parses an `INTERNALDATE` value.
#[must_use]
pub fn parse_internal_date(s: &str) -> Option<UtcTimestamp> {
    let s = s.trim();
    let (date, rest) = s.split_once(' ')?;
    let (time, zone) = rest.trim_start().split_once(' ')?;
    let mut d = date.split('-');
    let day: u32 = d.next()?.trim().parse().ok()?;
    let month = month_number(d.next()?)?;
    let year: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() {
        return None;
    }
    let mut t = time.split(':');
    let hour: u32 = t.next()?.parse().ok()?;
    let minute: u32 = t.next()?.parse().ok()?;
    let second: u32 = t.next()?.parse().ok()?;
    if t.next().is_some() || zone.len() != 5 {
        return None;
    }
    let sign = match zone.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let hh: i32 = zone.get(1..3)?.parse().ok()?;
    let mm: i32 = zone.get(3..5)?.parse().ok()?;
    if hh > 23 || mm > 59 {
        return None;
    }
    UtcTimestamp::from_civil(CivilDateTime { year, month, day, hour, minute, second }, sign * (hh * 60 + mm))
}

/// The UTC calendar date of `t` as a `SEARCH` date.
#[must_use]
pub fn search_date(t: UtcTimestamp) -> String {
    let c = t.to_civil();
    let month = c.month.checked_sub(1).and_then(|i| MONTHS.get(i as usize)).copied().unwrap_or("Jan");
    format!("{}-{}-{}", c.day, month, c.year)
}

fn month_number(name: &str) -> Option<u32> {
    let idx = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(name))?;
    u32::try_from(idx + 1).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_date_with_offset_and_padded_day() {
        let t = parse_internal_date("17-Jul-1996 02:44:25 -0700").unwrap();
        assert_eq!(t.to_rfc3339(), "1996-07-17T09:44:25Z");
        assert_eq!(parse_internal_date(" 1-Feb-2026 00:00:00 +0700").unwrap().to_rfc3339(), "2026-01-31T17:00:00Z");
        for bad in ["", "32-Jan-2026 00:00:00 +0000", "1-Foo-2026 00:00:00 +0000", "1-Jan-2026 00:00 +0000", "1-Jan-2026 00:00:00 0700"] {
            assert_eq!(parse_internal_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn search_dates_are_utc_calendar_days() {
        assert_eq!(search_date(UtcTimestamp::parse_rfc3339("1994-02-01T23:00:00Z").unwrap()), "1-Feb-1994");
    }
}
