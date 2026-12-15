//! "Gửi sau" (scheduled send) beside the Gửi button: quick times and a month calendar, all in
//! Vietnam time. Pure logic, no egui.

use vietmail_core_types::{CivilDateTime, UtcTimestamp};

use crate::reading::SnoozeChoice;
use crate::texts::ICT_OFFSET_MINUTES;

const DAY: i64 = 86_400_000;
const MINUTE: i64 = 60_000;
/// A scheduled time must be at least this far ahead.
pub const MIN_AHEAD_MINUTES: i64 = 2;

/// The calendar date and time in Vietnam at `at`.
#[must_use]
pub fn local(at: UtcTimestamp) -> CivilDateTime {
    at.saturating_add_millis(ICT_OFFSET_MINUTES * MINUTE).to_civil()
}

/// The instant shown as `day/month/year hour:minute` in Vietnam (`None` for an impossible date).
#[must_use]
pub fn at_local(year: i64, month: u32, day: u32, hour: u32, minute: u32) -> Option<UtcTimestamp> {
    let civil = CivilDateTime { year, month, day, hour, minute, second: 0 };
    UtcTimestamp::from_civil(civil, i32::try_from(ICT_OFFSET_MINUTES).ok()?)
}

/// The quick choices: "Chiều nay" (13:00, only before 12:30), "Sáng mai" (8:00) and "Sáng thứ
/// Hai" (8:00 next Monday, left out when that is tomorrow).
#[must_use]
pub fn quick_times(now: UtcTimestamp) -> Vec<(&'static str, UtcTimestamp)> {
    let mut out = Vec::new();
    let today = local(now);
    if today.hour * 60 + today.minute < 12 * 60 + 30
        && let Some(afternoon) = at_local(today.year, today.month, today.day, 13, 0)
    {
        out.push(("Chiều nay", afternoon));
    }
    let tomorrow = SnoozeChoice::Tomorrow.wake_at(now);
    out.push(("Sáng mai", tomorrow));
    let monday = SnoozeChoice::NextWeek.wake_at(now);
    if monday != tomorrow {
        out.push(("Sáng thứ Hai", monday));
    }
    out
}

/// The days of `month` laid out in weeks starting on Monday (6 rows; `None` outside the month).
#[must_use]
pub fn month_grid(year: i64, month: u32) -> [[Option<u8>; 7]; 6] {
    let mut grid = [[None; 7]; 6];
    let Some(first) = at_local(year, month, 1, 12, 0) else { return grid };
    let days = (1..=31u8).take_while(|d| at_local(year, month, u32::from(*d), 12, 0).is_some()).count();
    // 1970-01-01 was a Thursday: day 0 → weekday 3 counting from Monday.
    let offset = usize::try_from((first.as_millis().div_euclid(DAY) + 3).rem_euclid(7)).unwrap_or(0);
    for d in 0..days {
        let cell = offset + d;
        if let Some(slot) = grid.get_mut(cell / 7).and_then(|row| row.get_mut(cell % 7)) {
            *slot = u8::try_from(d + 1).ok();
        }
    }
    grid
}

/// The month before (`-1`) or after (`+1`) `year`/`month`.
#[must_use]
pub const fn shift_month(year: i64, month: u32, forward: bool) -> (i64, u32) {
    match (forward, month) {
        (true, 12) => (year + 1, 1),
        (true, m) => (year, m + 1),
        (false, 1) => (year - 1, 12),
        (false, m) => (year, m - 1),
    }
}

/// Why `at` cannot be used, if so: it must be at least [`MIN_AHEAD_MINUTES`] after `now`.
#[must_use]
pub fn validate_pick(at: UtcTimestamp, now: UtcTimestamp) -> Option<&'static str> {
    (at.as_millis() < now.as_millis() + MIN_AHEAD_MINUTES * MINUTE)
        .then_some("Chọn một thời điểm sau bây giờ ít nhất 2 phút.")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::texts::{date_time, parse_local_time};

    fn at(s: &str) -> UtcTimestamp {
        parse_local_time(s).unwrap()
    }

    fn labels(now: &str) -> Vec<(String, String)> {
        quick_times(at(now)).into_iter().map(|(l, t)| (l.to_owned(), date_time(t))).collect()
    }

    #[test]
    fn quick_times_follow_vietnam_time() {
        // Thursday 17/12/2026 10:00.
        assert_eq!(
            labels("17/12/2026 10:00"),
            [
                ("Chiều nay".to_owned(), "17/12/2026 13:00".to_owned()),
                ("Sáng mai".to_owned(), "18/12/2026 08:00".to_owned()),
                ("Sáng thứ Hai".to_owned(), "21/12/2026 08:00".to_owned()),
            ]
        );
        // After 12:30 there is no "this afternoon".
        assert_eq!(labels("17/12/2026 14:00").first().map(|(l, _)| l.as_str()), Some("Sáng mai"));
        assert_eq!(labels("17/12/2026 12:30").len(), 2);
        // Sunday: next Monday is tomorrow, offered once.
        assert_eq!(
            labels("20/12/2026 20:00"),
            [("Sáng mai".to_owned(), "21/12/2026 08:00".to_owned())]
        );
        // Just after midnight in Vietnam (still the previous day in UTC).
        assert_eq!(labels("18/12/2026 00:30")[0], ("Chiều nay".to_owned(), "18/12/2026 13:00".to_owned()));
    }

    #[test]
    fn the_month_grid_starts_on_monday() {
        // February 2028 is a leap month starting on a Tuesday.
        let feb = month_grid(2028, 2);
        assert_eq!(feb[0], [None, Some(1), Some(2), Some(3), Some(4), Some(5), Some(6)]);
        assert_eq!(feb[4][1], Some(29));
        assert_eq!(feb[4][2], None);
        assert!(feb[5].iter().all(Option::is_none));
        // November 2026 starts on a Sunday: six rows.
        let nov = month_grid(2026, 11);
        assert_eq!(nov[0][6], Some(1));
        assert_eq!(nov[5][0], Some(30));
        assert_eq!(shift_month(2026, 12, true), (2027, 1));
        assert_eq!(shift_month(2027, 1, false), (2026, 12));
    }

    #[test]
    fn a_pick_must_be_in_the_future() {
        let now = at("17/12/2026 10:00");
        assert!(validate_pick(at("17/12/2026 09:00"), now).is_some());
        assert!(validate_pick(at("17/12/2026 10:01"), now).is_some());
        assert_eq!(validate_pick(at("17/12/2026 10:02"), now), None);
        assert_eq!(at_local(2026, 12, 17, 13, 0), Some(at("17/12/2026 13:00")));
        assert_eq!(at_local(2026, 2, 30, 8, 0), None);
    }
}
