//! Quick search filter chips (`Có tệp`, `Chưa đọc`, `Từ…`, `Khoảng thời gian`), Vietnam-time
//! date range boundaries, query composition with conflict detection, correspondent suggestions,
//! and local/server hit deduplication. Pure logic, no egui.
//!
//! Every composed query reuses the engine's `Query::Search` / `Query::SearchServer` language
//! (`from:`, `has:attachment`, `is:unread`, `after:`, `before:`), never a separate search path.

use std::collections::HashSet;

use vietmail_core_types::{CivilDateTime, EmailAddress, ServerMessageRef, UtcTimestamp};
use vietmail_model::compose::fold_for_match;
use vietmail_ports::{MessageRecord, RemoteMessage};

use crate::send_later;
use crate::texts::ICT_OFFSET_MINUTES;

const DAY_MS: i64 = 86_400_000;

/// A calendar date in Vietnam time (UTC+7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalDate {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

impl LocalDate {
    /// Today's calendar date in Vietnam time (UTC+7) at `now`.
    #[must_use]
    pub fn today_vn(now: UtcTimestamp) -> Self {
        let c = send_later::local(now);
        Self { year: c.year, month: c.month, day: c.day }
    }

    /// Whether this date exists on the Gregorian calendar.
    #[must_use]
    pub fn is_valid(self) -> bool {
        let Ok(offset) = i32::try_from(ICT_OFFSET_MINUTES) else { return false };
        let civil = CivilDateTime { year: self.year, month: self.month, day: self.day, hour: 0, minute: 0, second: 0 };
        UtcTimestamp::from_civil(civil, offset).is_some()
    }

    /// Shifts this Vietnam calendar date by `days` (negative for past days).
    #[must_use]
    pub fn add_days(self, days: i64) -> Option<Self> {
        let noon = send_later::at_local(self.year, self.month, self.day, 12, 0)?;
        let shifted = UtcTimestamp::from_millis(noon.as_millis().checked_add(days.checked_mul(DAY_MS)?)?);
        let c = send_later::local(shifted);
        Some(Self { year: c.year, month: c.month, day: c.day })
    }

    /// ISO `YYYY-MM-DD` format consumed by `Query::Search`'s `after:` and `before:` operators.
    #[must_use]
    pub fn to_iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// Everyday Vietnamese `DD/MM/YYYY` display format.
    #[must_use]
    pub fn to_vn(self) -> String {
        format!("{:02}/{:02}/{:04}", self.day, self.month, self.year)
    }

    /// Parses either Vietnamese `DD/MM/YYYY` (or `DD-MM-YYYY`) or ISO `YYYY-MM-DD` (or
    /// `YYYY/MM/DD`), validating that the calendar date is real.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let s = input.trim();
        let mut parts = s.split(['/', '-']);
        let a = parts.next()?;
        let b = parts.next()?;
        let c = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let date = if a.len() == 4 {
            Self { year: a.parse().ok()?, month: b.parse().ok()?, day: c.parse().ok()? }
        } else if c.len() == 4 {
            Self { year: c.parse().ok()?, month: b.parse().ok()?, day: a.parse().ok()? }
        } else {
            return None;
        };
        date.is_valid().then_some(date)
    }
}

/// Time range filter in Vietnam time (UTC+7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateRange {
    /// Today in Vietnam time (`[today 00:00, tomorrow 00:00)`).
    Today,
    /// Last 7 calendar days including today in Vietnam time.
    Last7Days,
    /// Last 30 calendar days including today in Vietnam time.
    Last30Days,
    /// The entire current Vietnam calendar month (`[1st 00:00, next month 1st 00:00)`).
    ThisMonth,
    /// Custom inclusive Vietnam calendar date range (`from` and/or `to` inclusive).
    Custom { from: Option<LocalDate>, to: Option<LocalDate> },
}

impl DateRange {
    /// Common preset choices offered in the `Khoảng thời gian` menu.
    pub const PRESETS: [Self; 4] = [Self::Today, Self::Last7Days, Self::Last30Days, Self::ThisMonth];

    /// Computes `(after_inclusive, before_exclusive)` Vietnam local dates for `after:` / `before:`.
    /// Because `Query::Search` evaluates `after:D` as `>= D 00:00 ICT` and `before:D` as
    /// `< D 00:00 ICT`, an inclusive end date `to` maps to `before:(to + 1 day)`.
    #[must_use]
    pub fn bounds(self, now: UtcTimestamp) -> (Option<LocalDate>, Option<LocalDate>) {
        let today = LocalDate::today_vn(now);
        let tomorrow = today.add_days(1);
        match self {
            Self::Today => (Some(today), tomorrow),
            Self::Last7Days => (today.add_days(-6), tomorrow),
            Self::Last30Days => (today.add_days(-29), tomorrow),
            Self::ThisMonth => {
                let start = LocalDate { year: today.year, month: today.month, day: 1 };
                let (next_year, next_month) = send_later::shift_month(today.year, today.month, true);
                let end = LocalDate { year: next_year, month: next_month, day: 1 };
                (Some(start), Some(end))
            }
            Self::Custom { from, to } => (from, to.and_then(|d| d.add_days(1))),
        }
    }

    /// Short Vietnamese label for presets and the active chip.
    #[must_use]
    pub fn chip_label(self) -> String {
        match self {
            Self::Today => "Hôm nay".to_owned(),
            Self::Last7Days => "7 ngày qua".to_owned(),
            Self::Last30Days => "30 ngày qua".to_owned(),
            Self::ThisMonth => "Tháng này".to_owned(),
            Self::Custom { from: Some(a), to: Some(b) } if a == b => a.to_vn(),
            Self::Custom { from: Some(a), to: Some(b) } => format!("{} – {}", a.to_vn(), b.to_vn()),
            Self::Custom { from: Some(a), to: None } => format!("Từ {}", a.to_vn()),
            Self::Custom { from: None, to: Some(b) } => format!("Đến {}", b.to_vn()),
            Self::Custom { from: None, to: None } => "Khoảng thời gian".to_owned(),
        }
    }
}

/// Parses and validates a custom inclusive date range (`dd/mm/yyyy` or `yyyy-mm-dd`).
///
/// # Errors
/// Returns a Vietnamese message when both fields are empty, a date is invalid, or `from > to`.
pub fn parse_custom_range(from_text: &str, to_text: &str) -> Result<DateRange, &'static str> {
    let from_trim = from_text.trim();
    let to_trim = to_text.trim();
    if from_trim.is_empty() && to_trim.is_empty() {
        return Err("Nhập ít nhất ngày bắt đầu hoặc ngày kết thúc.");
    }
    let from = if from_trim.is_empty() {
        None
    } else {
        Some(LocalDate::parse(from_trim).ok_or("Ngày bắt đầu không hợp lệ (dùng dd/mm/yyyy).")?)
    };
    let to = if to_trim.is_empty() {
        None
    } else {
        Some(LocalDate::parse(to_trim).ok_or("Ngày kết thúc không hợp lệ (dùng dd/mm/yyyy).")?)
    };
    if let (Some(a), Some(b)) = (from, to)
        && a > b
    {
        return Err("Ngày bắt đầu không được sau ngày kết thúc.");
    }
    Ok(DateRange::Custom { from, to })
}

/// Active `Từ…` sender filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FromFilter {
    /// Value emitted in `from:<value>` (email address or typed name/domain).
    pub value: String,
    /// Display label on the chip (person's display name if known, else `value`).
    pub label: String,
}

impl FromFilter {
    #[must_use]
    pub fn from_person(person: &EmailAddress) -> Self {
        let value = person.addr.trim().to_owned();
        let label = person
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(value.as_str())
            .to_owned();
        Self { value, label }
    }

    #[must_use]
    pub fn from_text(input: &str) -> Option<Self> {
        let cleaned = input.trim().trim_matches('"').trim();
        if cleaned.is_empty() {
            return None;
        }
        Some(Self { value: cleaned.to_owned(), label: cleaned.to_owned() })
    }
}

/// Suggests up to `limit` people from `correspondents` whose name or address contains every word
/// of `query` (case- and Vietnamese-diacritic-insensitive); with an empty query returns the first
/// `limit` people.
#[must_use]
pub fn suggest_senders<'a>(people: &'a [EmailAddress], query: &str, limit: usize) -> Vec<&'a EmailAddress> {
    let q = fold_for_match(query.trim());
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return people.iter().take(limit).collect();
    }
    people
        .iter()
        .filter(|p| {
            let addr = fold_for_match(&p.addr);
            let name = p.name.as_deref().map(fold_for_match).unwrap_or_default();
            words.iter().all(|w| addr.contains(w) || name.contains(w))
        })
        .take(limit)
        .collect()
}

/// Active quick filter chips under the search box.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchFilters {
    pub has_attachment: bool,
    pub unread: bool,
    pub from: Option<FromFilter>,
    pub date_range: Option<DateRange>,
}

impl SearchFilters {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.has_attachment && !self.unread && self.from.is_none() && self.date_range.is_none()
    }

    #[must_use]
    pub fn active_count(&self) -> usize {
        usize::from(self.has_attachment)
            + usize::from(self.unread)
            + usize::from(self.from.is_some())
            + usize::from(self.date_range.is_some())
    }

    pub fn clear_all(&mut self) {
        *self = Self::default();
    }
}

/// Result of combining the user's typed search box text with active filter chips.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposedQuery {
    /// Query string passed directly to both `Query::Search` and `Query::SearchServer`.
    pub query: String,
    /// Vietnamese notices explaining any resolved or detected operator conflict.
    pub notices: Vec<String>,
}

/// Splits raw search text into whitespace-delimited tokens while keeping `"quoted phrases"`
/// (including `key:"quoted value"`) together without stripping the quotes.
fn split_raw_tokens(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    for (i, c) in input.char_indices() {
        match c {
            '"' => {
                if start.is_none() {
                    start = Some(i);
                }
                quoted = !quoted;
            }
            c if c.is_whitespace() && !quoted => {
                if let Some(s) = start.take()
                    && let Some(slice) = input.get(s..i)
                {
                    out.push(slice);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(s) = start
        && let Some(slice) = input.get(s..)
    {
        out.push(slice);
    }
    out
}

fn unquote(s: &str) -> String {
    s.replace('"', "")
}

/// Formats `from:<value>`, quoting if the value contains whitespace.
fn format_from_operator(value: &str) -> String {
    let clean = value.replace('"', "");
    if clean.chars().any(char::is_whitespace) {
        format!("from:\"{clean}\"")
    } else {
        format!("from:{clean}")
    }
}

/// Parses an ISO/slash `YYYY-MM-DD` / `YYYY/MM/DD` date exactly like `vietmail-search-index`.
fn parse_operator_date(value: &str) -> Option<LocalDate> {
    let mut parts = value.split(['-', '/']);
    let y: i64 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let date = LocalDate { year: y, month: m, day: d };
    date.is_valid().then_some(date)
}

/// Composes the user's typed text and active filter chips into a single query string in the
/// engine's existing `Query::Search` / `Query::SearchServer` syntax.
///
/// Typed operators and active chips never contradict each other silently:
/// - Redundant identical operators (`has:attachment`, `is:unread`, same `from:`) are deduplicated.
/// - Conflicting typed operators (`is:read` vs `Chưa đọc`, another `from:` vs `Từ…`, or typed
///   `after:`/`before:` vs `Khoảng thời gian`) yield to the active chip and produce an explicit
///   Vietnamese notice in [`ComposedQuery::notices`].
/// - Contradictory typed-only operators (`is:read` + `is:unread`, or `after:` >= `before:`) also
///   produce a clear notice.
#[must_use]
#[allow(clippy::too_many_lines)] // one branch per recognized operator with explicit conflict notices
pub fn compose_query(typed: &str, filters: &SearchFilters, now: UtcTimestamp) -> ComposedQuery {
    let mut kept: Vec<String> = Vec::new();
    let mut notices: Vec<String> = Vec::new();

    let mut seen_has_attachment = false;
    let mut seen_unread = false;
    let mut seen_read = false;
    let mut seen_from_chip = false;
    let mut warned_read_conflict = false;
    let mut warned_date_conflict = false;
    let mut typed_after: Option<LocalDate> = None;
    let mut typed_before: Option<LocalDate> = None;

    for raw in split_raw_tokens(typed) {
        if let Some((key, raw_val)) = raw.split_once(':') {
            let key_lower = key.to_ascii_lowercase();
            let val = unquote(raw_val);
            match key_lower.as_str() {
                "has" if val.eq_ignore_ascii_case("attachment") => {
                    if !seen_has_attachment {
                        seen_has_attachment = true;
                        kept.push(raw.to_owned());
                    }
                    continue;
                }
                "is" if val.eq_ignore_ascii_case("unread") => {
                    if !seen_unread {
                        seen_unread = true;
                        kept.push(raw.to_owned());
                    }
                    continue;
                }
                "is" if val.eq_ignore_ascii_case("read") => {
                    if filters.unread {
                        if !warned_read_conflict {
                            warned_read_conflict = true;
                            notices.push("Đang ưu tiên bộ lọc «Chưa đọc» thay cho «is:read» trong ô tìm.".to_owned());
                        }
                        continue;
                    }
                    seen_read = true;
                    kept.push(raw.to_owned());
                    continue;
                }
                "from" if !val.trim().is_empty() => {
                    if let Some(from_chip) = &filters.from {
                        if val.trim().eq_ignore_ascii_case(from_chip.value.trim()) {
                            if !seen_from_chip {
                                seen_from_chip = true;
                                kept.push(raw.to_owned());
                            }
                        } else {
                            notices.push(format!(
                                "Đang ưu tiên bộ lọc «Từ: {}» thay cho «{raw}» trong ô tìm.",
                                from_chip.label
                            ));
                        }
                        continue;
                    }
                    kept.push(raw.to_owned());
                    continue;
                }
                "after" | "before" => {
                    if let Some(d) = parse_operator_date(val.trim()) {
                        if filters.date_range.is_some() {
                            if !warned_date_conflict {
                                warned_date_conflict = true;
                                notices.push(
                                    "Đang ưu tiên bộ lọc «Khoảng thời gian» thay cho điều kiện ngày trong ô tìm."
                                        .to_owned(),
                                );
                            }
                            continue;
                        }
                        if key_lower == "after" {
                            typed_after = Some(typed_after.map_or(d, |prev| prev.max(d)));
                        } else {
                            typed_before = Some(typed_before.map_or(d, |prev| prev.min(d)));
                        }
                        kept.push(raw.to_owned());
                        continue;
                    }
                }
                _ => {}
            }
        }
        kept.push(raw.to_owned());
    }

    if !filters.unread && seen_read && seen_unread {
        notices.push("Ô tìm có cả «is:read» và «is:unread» nên không thể khớp thư nào.".to_owned());
    }
    if filters.date_range.is_none()
        && let (Some(a), Some(b)) = (typed_after, typed_before)
        && a >= b
    {
        notices.push("Khoảng ngày trong ô tìm không khớp thư nào (after: phải nhỏ hơn before:).".to_owned());
    }

    if filters.has_attachment && !seen_has_attachment {
        kept.push("has:attachment".to_owned());
    }
    if filters.unread && !seen_unread {
        kept.push("is:unread".to_owned());
    }
    if let Some(from) = &filters.from
        && !seen_from_chip
    {
        kept.push(format_from_operator(&from.value));
    }
    if let Some(range) = filters.date_range {
        let (after, before) = range.bounds(now);
        if let Some(a) = after {
            kept.push(format!("after:{}", a.to_iso()));
        }
        if let Some(b) = before {
            kept.push(format!("before:{}", b.to_iso()));
        }
    }

    ComposedQuery { query: kept.join(" "), notices }
}

/// Extracts and normalizes the RFC 5322 `Message-ID` from a raw header block (without angle
/// brackets, trimmed, ASCII lowercased).
fn extract_rfc_message_id(headers: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(headers).ok()?;
    let mut current_value: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if let Some(val) = &mut current_value {
                val.push_str(line.trim());
            }
            continue;
        }
        if current_value.is_some() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("message-id")
        {
            current_value = Some(value.trim().to_owned());
        }
    }
    let id = current_value?;
    normalize_rfc_id(&id)
}

fn normalize_rfc_id(id: &str) -> Option<String> {
    let cleaned = id.trim().trim_start_matches('<').trim_end_matches('>').trim();
    (!cleaned.is_empty()).then(|| cleaned.to_ascii_lowercase())
}

/// Removes any server search hit that is already present in `local` or duplicated within `server`
/// (matching by `ServerMessageRef`, RFC `Message-ID`, or `(server_thread_id, received_at, size)`).
#[must_use]
pub fn dedup_server_hits(local: &[MessageRecord], server: Vec<RemoteMessage>) -> Vec<RemoteMessage> {
    let local_rfc_ids: HashSet<String> =
        local.iter().filter_map(|m| m.rfc_message_id.as_deref().and_then(normalize_rfc_id)).collect();
    let local_thread_fp: HashSet<(&str, UtcTimestamp, u64)> = local
        .iter()
        .filter_map(|m| m.server_thread_id.as_deref().map(|t| (t, m.received_at, m.size)))
        .collect();

    let mut seen_refs: HashSet<ServerMessageRef> = HashSet::new();
    let mut seen_rfc_ids: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(server.len());

    for hit in server {
        if !seen_refs.insert(hit.server.clone()) {
            continue;
        }
        if let Some(rfc_id) = hit.headers.as_deref().and_then(extract_rfc_message_id)
            && (local_rfc_ids.contains(&rfc_id) || !seen_rfc_ids.insert(rfc_id))
        {
            continue;
        }
        if let Some(thread) = hit.server_thread_id.as_deref()
            && local_thread_fp.contains(&(thread, hit.received_at, hit.size))
        {
            continue;
        }
        out.push(hit);
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeSet;

    use vietmail_core_types::MessageId;

    use super::*;
    use crate::texts::parse_local_time;

    fn vn(s: &str) -> UtcTimestamp {
        parse_local_time(s).unwrap()
    }

    #[test]
    fn vietnam_date_ranges_use_exact_local_day_boundaries() {
        // 00:30 ICT on 15/12/2026 is still 14/12/2026 17:30 UTC: must resolve to 15/12/2026!
        let early_morning = vn("15/12/2026 00:30");
        assert_eq!(LocalDate::today_vn(early_morning), LocalDate { year: 2026, month: 12, day: 15 });

        let (a, b) = DateRange::Today.bounds(early_morning);
        assert_eq!(a.unwrap().to_iso(), "2026-12-15");
        assert_eq!(b.unwrap().to_iso(), "2026-12-16");

        // 7 days including today: 09..=15 -> after:2026-12-09 before:2026-12-16.
        let (a7, b7) = DateRange::Last7Days.bounds(early_morning);
        assert_eq!((a7.unwrap().to_iso(), b7.unwrap().to_iso()), ("2026-12-09".into(), "2026-12-16".into()));

        // 30 days across month boundary: 16/11..=15/12.
        let (a30, b30) = DateRange::Last30Days.bounds(early_morning);
        assert_eq!((a30.unwrap().to_iso(), b30.unwrap().to_iso()), ("2026-11-16".into(), "2026-12-16".into()));

        // ThisMonth in December crosses year boundary cleanly.
        let (am, bm) = DateRange::ThisMonth.bounds(early_morning);
        assert_eq!((am.unwrap().to_iso(), bm.unwrap().to_iso()), ("2026-12-01".into(), "2027-01-01".into()));

        // Custom inclusive end date 28/02/2028 (leap year!) maps before: to 2028-02-29.
        let custom = parse_custom_range("25/02/2028", "28/02/2028").unwrap();
        let (ac, bc) = custom.bounds(early_morning);
        assert_eq!((ac.unwrap().to_iso(), bc.unwrap().to_iso()), ("2028-02-25".into(), "2028-02-29".into()));

        // Custom inclusive end date 29/02/2028 maps before: to 2028-03-01.
        let leap = parse_custom_range("29/02/2028", "29/02/2028").unwrap();
        let (al, bl) = leap.bounds(early_morning);
        assert_eq!((al.unwrap().to_iso(), bl.unwrap().to_iso()), ("2028-02-29".into(), "2028-03-01".into()));

        assert!(parse_custom_range("30/02/2026", "").is_err());
        assert!(parse_custom_range("20/12/2026", "10/12/2026").is_err());
        assert!(parse_custom_range("", "").is_err());
    }

    #[test]
    fn compose_query_combines_chips_with_or_without_typed_text() {
        let now = vn("15/12/2026 13:40");
        // Chips only (no typed text).
        let filters = SearchFilters {
            has_attachment: true,
            unread: true,
            from: Some(FromFilter::from_person(&EmailAddress::with_name("Trần Bình", "binh@vietsoft.vn"))),
            date_range: Some(DateRange::Today),
        };
        let composed = compose_query("", &filters, now);
        assert_eq!(
            composed.query,
            "has:attachment is:unread from:binh@vietsoft.vn after:2026-12-15 before:2026-12-16"
        );
        assert!(composed.notices.is_empty());

        // Typed text + chips + multi-word From value (quoted).
        let with_space = SearchFilters {
            has_attachment: true,
            unread: false,
            from: FromFilter::from_text("Trần Bình"),
            date_range: None,
        };
        let composed2 = compose_query("báo cáo quý", &with_space, now);
        assert_eq!(composed2.query, "báo cáo quý has:attachment from:\"Trần Bình\"");
        assert!(composed2.notices.is_empty());
    }

    #[test]
    fn compose_query_deduplicates_and_never_contradicts_silently() {
        let now = vn("15/12/2026 13:40");
        // Redundant typed operators are deduplicated without spurious warnings.
        let same = SearchFilters {
            has_attachment: true,
            unread: true,
            from: FromFilter::from_text("ketoan@vietsoft.vn"),
            date_range: None,
        };
        let dedup = compose_query("has:attachment is:unread from:ketoan@vietsoft.vn hóa đơn", &same, now);
        assert_eq!(dedup.query, "has:attachment is:unread from:ketoan@vietsoft.vn hóa đơn");
        assert!(dedup.notices.is_empty());

        // Contradictions: is:read vs Chưa đọc, different from: vs Từ chip, typed date vs Khoảng thời gian.
        let conflict = SearchFilters {
            has_attachment: false,
            unread: true,
            from: Some(FromFilter::from_person(&EmailAddress::with_name("Minh", "minh@vietsoft.vn"))),
            date_range: Some(DateRange::Today),
        };
        let res = compose_query("is:read from:other@vietsoft.vn before:2026-01-01 báo cáo", &conflict, now);
        assert_eq!(res.query, "báo cáo is:unread from:minh@vietsoft.vn after:2026-12-15 before:2026-12-16");
        assert_eq!(res.notices.len(), 3, "all three conflicts surfaced explicitly: {:?}", res.notices);
    }

    #[test]
    fn suggest_senders_matches_vietnamese_names_without_diacritics() {
        let people = vec![
            EmailAddress::with_name("Nguyễn Minh Anh", "anh.nguyen@vietsoft.vn"),
            EmailAddress::with_name("Trần Thị Bình", "binh.tran@vietsoft.vn"),
            EmailAddress::new("ketoan@vietsoft.vn"),
        ];
        assert_eq!(suggest_senders(&people, "", 2).len(), 2);
        let hits = suggest_senders(&people, "tran binh", 6);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits.first().unwrap().addr, "binh.tran@vietsoft.vn");
    }

    #[test]
    fn dedup_server_hits_removes_local_and_duplicate_server_entries() {
        let at = vn("15/12/2026 10:00");
        let local = vec![MessageRecord {
            id: MessageId::new(),
            mailboxes: BTreeSet::new(),
            keywords: BTreeSet::new(),
            thread: None,
            server_thread_id: Some("thr-1".into()),
            received_at: at,
            sent_at: None,
            subject: "Báo cáo".into(),
            from: vec![],
            to: vec![],
            cc: vec![],
            rfc_message_id: Some("msg-local@example.vn".into()),
            in_reply_to: vec![],
            references: vec![],
            size: 2048,
            has_attachment: false,
            encrypted: false,
            bulk: false,
            body: None,
        }];
        let make_remote = |uid: &str, thread: Option<&str>, headers: Option<&str>| RemoteMessage {
            server: ServerMessageRef::Jmap { id: vietmail_core_types::JmapEmailId(uid.into()) },
            mailboxes: vec![],
            keywords: vec![],
            server_thread_id: thread.map(str::to_owned),
            received_at: at,
            size: 2048,
            headers: headers.map(|h| h.as_bytes().to_vec()),
        };
        let server = vec![
            // Duplicate of local by RFC Message-ID (with angle brackets and mixed case).
            make_remote("srv-1", None, Some("From: a@x.vn\r\nMessage-ID: <MSG-LOCAL@example.vn>\r\n")),
            // Duplicate of local by (server_thread_id, received_at, size).
            make_remote("srv-2", Some("thr-1"), None),
            // Genuine server-only hit.
            make_remote("srv-3", Some("thr-2"), Some("Message-ID: <remote-only@example.vn>\r\n")),
            // Duplicate within server list itself (same ServerMessageRef).
            make_remote("srv-3", Some("thr-2"), Some("Message-ID: <remote-only@example.vn>\r\n")),
            // Duplicate within server list by RFC Message-ID.
            make_remote("srv-4", Some("thr-3"), Some("Message-ID: <remote-only@example.vn>\r\n")),
        ];
        let deduped = dedup_server_hits(&local, server);
        assert_eq!(deduped.len(), 1);
        assert_eq!(
            deduped.first().unwrap().server,
            ServerMessageRef::Jmap { id: vietmail_core_types::JmapEmailId("srv-3".into()) }
        );
    }
}
