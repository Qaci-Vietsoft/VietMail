//! iCalendar (RFC 5545) reading for meeting invitations sent by mail (iMIP, RFC 6047) and the
//! iTIP `REPLY` writer (RFC 5546). Pure and bounded: hostile input yields an [`ErrorCode`] or
//! skipped events, never a panic.
//!
//! Limits: ≤ 1 MiB, ≤ 50 `VEVENT`s and components nested ≤ 8 deep (`limit_exceeded{calendar_size}`);
//! no `VCALENDAR` or unbalanced `BEGIN`/`END` → `invalid_input{calendar}`. Events without `UID`
//! or a readable `DTSTART` are skipped.
//!
//! Time zones: `Z` times; a `VTIMEZONE` in the object (fixed offsets, or yearly
//! `BYMONTH`+`BYDAY=±nDD` daylight rules); else a small table of zones VietMail users meet. An
//! unknown zone, a floating time or an all-day date keeps its local fields and has no instant.

use vietmail_core_types::{
    Attendee, Calendar, CalendarEvent, CalendarTime, CivilDateTime, EmailAddress, ErrorCode, InputField, ItipMethod,
    LimitKind, PartStat, RsvpResponse, UtcTimestamp, days_in_month,
};

/// The largest calendar object read.
pub const MAX_CALENDAR_BYTES: usize = 1024 * 1024;
/// The most events one calendar object may carry.
pub const MAX_EVENTS: usize = 50;
/// The deepest component nesting accepted (`VCALENDAR` › `VEVENT` › `VALARM` is 3).
pub const MAX_NESTING: usize = 8;
/// The product identifier written into replies.
pub const PRODID: &str = "-//VietSoft//VietMail//VI";

const MAX_ATTENDEES: usize = 500;
const MAX_UID: usize = 512;
const MAX_SHORT_TEXT: usize = 1024;
const MAX_DESCRIPTION: usize = 16 * 1024;
const MAX_TZID: usize = 128;
const MAX_PARAMS: usize = 32;
const MAX_ADDRESS: usize = 320;
const MILLIS_PER_MINUTE: i64 = 60_000;
const MILLIS_PER_DAY: i64 = 86_400_000;

/// Reads a calendar object.
///
/// # Errors
/// `limit_exceeded{calendar_size}` over 1 MiB, 50 events or 8 nesting levels;
/// `invalid_input{calendar}` when there is no `VCALENDAR` or `BEGIN`/`END` do not balance.
pub fn parse_calendar(bytes: &[u8]) -> Result<Calendar, ErrorCode> {
    if bytes.len() > MAX_CALENDAR_BYTES {
        return Err(too_large());
    }
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);

    let mut stack: Vec<String> = Vec::new();
    let mut saw_calendar = false;
    let mut method: Option<ItipMethod> = None;
    let mut events_seen = 0_usize;
    let mut drafts: Vec<EventDraft> = Vec::new();
    let mut zones: Vec<TimeZone> = Vec::new();
    let mut event: Option<EventDraft> = None;
    let mut zone: Option<TimeZone> = None;
    let mut observance: Option<ObservanceDraft> = None;

    for line in unfold(text) {
        let Some(cl) = parse_line(&line) else { continue };
        match cl.name.as_str() {
            "BEGIN" => {
                let comp = component_name(&cl.value)?;
                if stack.len() >= MAX_NESTING {
                    return Err(too_large());
                }
                if comp == "VEVENT" {
                    events_seen += 1;
                    if events_seen > MAX_EVENTS {
                        return Err(too_large());
                    }
                }
                match (stack.last().map(String::as_str), comp.as_str()) {
                    (None, "VCALENDAR") => saw_calendar = true,
                    (Some("VCALENDAR"), "VEVENT") => event = Some(EventDraft::default()),
                    (Some("VCALENDAR"), "VTIMEZONE") => zone = Some(TimeZone::default()),
                    (Some("VTIMEZONE"), "STANDARD" | "DAYLIGHT") => observance = Some(ObservanceDraft::default()),
                    _ => {}
                }
                stack.push(comp);
            }
            "END" => {
                let comp = component_name(&cl.value)?;
                if stack.last() != Some(&comp) {
                    return Err(invalid());
                }
                stack.pop();
                match (stack.last().map(String::as_str), comp.as_str()) {
                    (Some("VCALENDAR"), "VEVENT") => drafts.extend(event.take()),
                    (Some("VCALENDAR"), "VTIMEZONE") => zones.extend(zone.take()),
                    (Some("VTIMEZONE"), "STANDARD" | "DAYLIGHT") => {
                        if let (Some(o), Some(z)) = (observance.take(), zone.as_mut()) {
                            z.observances.push(o.finish());
                        }
                    }
                    _ => {}
                }
            }
            _ => match (stack.len(), stack.last().map(String::as_str)) {
                (1, Some("VCALENDAR")) if cl.name == "METHOD" => {
                    method.get_or_insert_with(|| parse_method(&cl.value));
                }
                (2, Some("VEVENT")) => {
                    if let Some(e) = event.as_mut() {
                        e.apply(&cl);
                    }
                }
                (2, Some("VTIMEZONE")) if cl.name == "TZID" => {
                    if let Some(z) = zone.as_mut() {
                        z.tzid = clean(&cl.value, MAX_TZID);
                    }
                }
                (3, Some("STANDARD" | "DAYLIGHT")) => {
                    if let Some(o) = observance.as_mut() {
                        o.apply(&cl);
                    }
                }
                _ => {}
            },
        }
    }
    if !stack.is_empty() || !saw_calendar {
        return Err(invalid());
    }
    let events = drafts.into_iter().filter_map(|d| d.finish(&zones)).collect();
    Ok(Calendar { method, events })
}

/// The iTIP `REPLY` answering `event` for `attendee` (CRLF lines folded at 75 octets).
///
/// Every value is re-serialised from parsed data: times from [`CalendarTime`] (as UTC when the
/// instant is known), text escaped, parameter values quoted with `"` and control characters
/// removed, so nothing from the invitation can add a line or a property.
#[must_use]
pub fn rsvp_reply(event: &CalendarEvent, attendee: &EmailAddress, response: RsvpResponse, now: UtcTimestamp) -> String {
    let mut lines = event_lines(event, Some("REPLY"), now);
    lines.push(address_line("ATTENDEE", attendee, Some(response.partstat())));
    finish_event(lines, &event.summary)
}

/// Serializes a parsed event for local calendar import or cancellation.
///
/// # Errors
/// The regenerated event does not round-trip as one valid calendar object, or exceeds the
/// calendar parser's limits.
pub fn calendar_handoff(event: &CalendarEvent, cancelled: bool, now: UtcTimestamp) -> Result<String, ErrorCode> {
    if cancelled && event.organizer.is_none() {
        return Err(invalid());
    }
    // An RSVP handoff is an import with attendee status. iTIP PUBLISH forbids ATTENDEE.
    let mut lines = event_lines(event, cancelled.then_some("CANCEL"), now);
    if cancelled {
        lines.push("STATUS:CANCELLED".to_owned());
    }
    if let Some(location) = &event.location {
        lines.push(format!("LOCATION:{}", escape_text(location)));
    }
    if let Some(description) = &event.description {
        lines.push(format!("DESCRIPTION:{}", escape_text(description)));
    }
    if let Some(rule) = &event.rrule {
        if rule.is_empty() || !rule.bytes().all(|b| b.is_ascii_alphanumeric() || b";=,+-".contains(&b)) {
            return Err(invalid());
        }
        lines.push(format!("RRULE:{rule}"));
    }
    for attendee in &event.attendees {
        let name = if attendee.rsvp { "ATTENDEE;RSVP=TRUE" } else { "ATTENDEE" };
        lines.push(address_line(name, &attendee.address, Some(attendee.partstat)));
    }
    let text = finish_event(lines, &event.summary);
    let calendar = parse_calendar(text.as_bytes())?;
    let [parsed] = calendar.events.as_slice() else { return Err(invalid()) };
    if parsed.uid != event.uid || parsed.recurrence_id.is_some() != event.recurrence_id.is_some()
        || parsed.end.is_some() != event.end.is_some()
    {
        return Err(invalid());
    }
    Ok(text)
}

fn event_lines(event: &CalendarEvent, method: Option<&str>, now: UtcTimestamp) -> Vec<String> {
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        format!("PRODID:{PRODID}"),
    ];
    if let Some(method) = method {
        lines.push(format!("METHOD:{method}"));
    }
    lines.extend([
        "BEGIN:VEVENT".to_owned(),
        format!("UID:{}", escape_text(&event.uid)),
        format!("SEQUENCE:{}", event.sequence),
        format!("DTSTAMP:{}", utc_stamp(now)),
    ]);
    if let Some(r) = &event.recurrence_id {
        lines.push(time_line("RECURRENCE-ID", r));
    }
    lines.push(time_line("DTSTART", &event.start));
    if let Some(e) = &event.end {
        lines.push(time_line("DTEND", e));
    }
    if let Some(o) = &event.organizer {
        lines.push(address_line("ORGANIZER", o, None));
    }
    lines
}

fn finish_event(mut lines: Vec<String>, summary: &str) -> String {
    lines.push(format!("SUMMARY:{}", escape_text(summary)));
    lines.push("END:VEVENT".to_owned());
    lines.push("END:VCALENDAR".to_owned());
    let mut out = String::new();
    for line in &lines {
        push_folded(&mut out, line);
    }
    out
}

fn too_large() -> ErrorCode {
    ErrorCode::LimitExceeded { limit: LimitKind::CalendarSize }
}

fn invalid() -> ErrorCode {
    ErrorCode::InvalidInput { field: InputField::Calendar }
}

fn component_name(value: &str) -> Result<String, ErrorCode> {
    let name = value.trim();
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(invalid());
    }
    Ok(name.to_ascii_uppercase())
}

// ---------------------------------------------------------------------------------------------
// Content lines

/// Joins folded lines (CRLF or LF, continuation starts with a space or a tab).
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix([' ', '\t']) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
            }
        } else if !line.is_empty() {
            lines.push(line.to_owned());
        }
    }
    lines
}

struct ContentLine {
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

impl ContentLine {
    fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

/// `NAME *(";" param) ":" value`, parameter values optionally quoted. `None` when malformed.
fn parse_line(line: &str) -> Option<ContentLine> {
    let name_end = line.find([';', ':'])?;
    let name = line.get(..name_end)?.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    let mut rest = line.get(name_end..)?;
    loop {
        if let Some(value) = rest.strip_prefix(':') {
            return Some(ContentLine { name, params, value: value.to_owned() });
        }
        rest = rest.strip_prefix(';')?;
        let eq = rest.find('=')?;
        let pname = rest.get(..eq)?;
        if pname.contains([':', ';', '"']) {
            return None;
        }
        rest = rest.get(eq + 1..)?;
        let mut value = String::new();
        loop {
            if let Some(quoted) = rest.strip_prefix('"') {
                let end = quoted.find('"')?;
                value.push_str(quoted.get(..end)?);
                rest = quoted.get(end + 1..)?;
            } else {
                let end = rest.find([',', ';', ':']).unwrap_or(rest.len());
                value.push_str(rest.get(..end)?);
                rest = rest.get(end..)?;
            }
            match rest.strip_prefix(',') {
                Some(r) => {
                    value.push(',');
                    rest = r;
                }
                None => break,
            }
        }
        if params.len() < MAX_PARAMS {
            params.push((pname.trim().to_ascii_uppercase(), value));
        }
    }
}

/// Characters that reorder or hide what the user reads.
fn is_bidi_or_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// A TEXT value unescaped (`\\ \; \, \n`), control and bidi characters dropped, capped.
fn unescape_text(value: &str, cap: usize) -> String {
    let mut out = String::new();
    let mut count = 0_usize;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        let c = if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => '\n',
                Some(other) => other,
                None => break,
            }
        } else {
            c
        };
        if (c.is_control() && c != '\n') || is_bidi_or_invisible(c) {
            continue;
        }
        if count >= cap {
            break;
        }
        out.push(c);
        count += 1;
    }
    out.trim().to_owned()
}

/// A raw value with control and bidi characters dropped, trimmed and capped.
fn clean(value: &str, cap: usize) -> String {
    value.chars().filter(|c| !c.is_control() && !is_bidi_or_invisible(*c)).take(cap).collect::<String>().trim().to_owned()
}

fn parse_method(value: &str) -> ItipMethod {
    let name = value.trim().to_ascii_uppercase();
    match name.as_str() {
        "REQUEST" => ItipMethod::Request,
        "CANCEL" => ItipMethod::Cancel,
        "REPLY" => ItipMethod::Reply,
        "PUBLISH" => ItipMethod::Publish,
        _ => ItipMethod::Other { name: name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(32).collect() },
    }
}

fn parse_partstat(value: Option<&str>) -> PartStat {
    match value.map(|v| v.trim().to_ascii_uppercase()).as_deref() {
        Some("ACCEPTED") => PartStat::Accepted,
        Some("DECLINED") => PartStat::Declined,
        Some("TENTATIVE") => PartStat::Tentative,
        Some("DELEGATED") => PartStat::Delegated,
        _ => PartStat::NeedsAction,
    }
}

const fn partstat_name(p: PartStat) -> &'static str {
    match p {
        PartStat::NeedsAction => "NEEDS-ACTION",
        PartStat::Accepted => "ACCEPTED",
        PartStat::Declined => "DECLINED",
        PartStat::Tentative => "TENTATIVE",
        PartStat::Delegated => "DELEGATED",
    }
}

/// `mailto:` cal-address (or a bare address) with its `CN`.
fn cal_address(cl: &ContentLine) -> Option<EmailAddress> {
    let v = cl.value.trim();
    let addr = match v.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("mailto:") => v.get(7..)?,
        _ => v,
    }
    .trim();
    let bad = |c: char| c.is_control() || c.is_whitespace() || matches!(c, '"' | '<' | '>' | ',' | ';' | ':' | '\\');
    if addr.is_empty() || addr.len() > MAX_ADDRESS || !addr.contains('@') || addr.chars().any(bad) {
        return None;
    }
    let name = cl.param("CN").map(|n| clean(n, 256)).filter(|n| !n.is_empty());
    Some(EmailAddress { name, addr: addr.to_owned() })
}

// ---------------------------------------------------------------------------------------------
// Events

/// A date-time property as written, resolved once every `VTIMEZONE` has been read.
struct RawTime {
    value: String,
    tzid: Option<String>,
    date: bool,
}

impl RawTime {
    fn from_line(cl: &ContentLine) -> Self {
        Self {
            value: cl.value.trim().to_owned(),
            tzid: cl.param("TZID").map(|t| clean(t, MAX_TZID)).filter(|t| !t.is_empty()),
            date: cl.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE")),
        }
    }

    fn resolve(&self, zones: &[TimeZone]) -> Option<CalendarTime> {
        let (civil, date_only, is_utc) = parse_civil(&self.value, self.date)?;
        let tzid = if date_only || is_utc { None } else { self.tzid.clone() };
        let utc = if date_only {
            None
        } else if is_utc {
            UtcTimestamp::from_civil(civil, 0)
        } else {
            tzid.as_deref().and_then(|id| zone_offset(zones, id, civil)).and_then(|o| UtcTimestamp::from_civil(civil, o))
        };
        let CivilDateTime { year, month, day, hour, minute, second } = civil;
        Some(CalendarTime { year, month, day, hour, minute, second, date_only, tzid, utc })
    }
}

#[derive(Default)]
struct EventDraft {
    uid: Option<String>,
    sequence: u32,
    summary: Option<String>,
    location: Option<String>,
    description: Option<String>,
    start: Option<RawTime>,
    end: Option<RawTime>,
    rrule: Option<String>,
    recurrence_id: Option<RawTime>,
    organizer: Option<EmailAddress>,
    attendees: Vec<Attendee>,
}

impl EventDraft {
    fn apply(&mut self, cl: &ContentLine) {
        match cl.name.as_str() {
            "UID" => self.uid = Some(unescape_text(&cl.value, MAX_UID + 1)),
            "SEQUENCE" => self.sequence = cl.value.trim().parse().unwrap_or(0),
            "SUMMARY" => self.summary = Some(unescape_text(&cl.value, MAX_SHORT_TEXT)),
            "LOCATION" => self.location = Some(unescape_text(&cl.value, MAX_SHORT_TEXT)),
            "DESCRIPTION" => self.description = Some(unescape_text(&cl.value, MAX_DESCRIPTION)),
            "DTSTART" => self.start = Some(RawTime::from_line(cl)),
            "DTEND" => self.end = Some(RawTime::from_line(cl)),
            "RECURRENCE-ID" => self.recurrence_id = Some(RawTime::from_line(cl)),
            "RRULE" => self.rrule = Some(clean(&cl.value, MAX_SHORT_TEXT)),
            "ORGANIZER" => self.organizer = cal_address(cl),
            "ATTENDEE" if self.attendees.len() < MAX_ATTENDEES => {
                if let Some(address) = cal_address(cl) {
                    self.attendees.push(Attendee {
                        address,
                        partstat: parse_partstat(cl.param("PARTSTAT")),
                        rsvp: cl.param("RSVP").is_some_and(|v| v.trim().eq_ignore_ascii_case("TRUE")),
                    });
                }
            }
            _ => {}
        }
    }

    fn finish(self, zones: &[TimeZone]) -> Option<CalendarEvent> {
        let uid = self.uid.filter(|u| !u.is_empty() && u.chars().count() <= MAX_UID && !u.contains('\n'))?;
        let start = self.start?.resolve(zones)?;
        Some(CalendarEvent {
            uid,
            sequence: self.sequence,
            summary: self.summary.unwrap_or_default(),
            location: self.location.filter(|s| !s.is_empty()),
            description: self.description.filter(|s| !s.is_empty()),
            start,
            end: self.end.and_then(|e| e.resolve(zones)),
            rrule: self.rrule.filter(|s| !s.is_empty()),
            recurrence_id: self.recurrence_id.and_then(|r| r.resolve(zones)),
            organizer: self.organizer,
            attendees: self.attendees,
        })
    }
}

/// `YYYYMMDD` or `YYYYMMDDTHHMMSS[Z]` → (civil, date only, UTC).
fn parse_civil(value: &str, date_param: bool) -> Option<(CivilDateTime, bool, bool)> {
    let num = |from: usize, to: usize| -> Option<u32> {
        let s = value.get(from..to)?;
        if s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
    };
    let (year, month, day) = (i64::from(num(0, 4)?), num(4, 6)?, num(6, 8)?);
    let date_only = value.len() == 8;
    if date_param && !date_only {
        return None;
    }
    let (hour, minute, second, utc) = if date_only {
        (0, 0, 0, false)
    } else {
        if !value.get(8..9)?.eq_ignore_ascii_case("T") {
            return None;
        }
        let utc = match value.get(15..)? {
            "" => false,
            "Z" | "z" => true,
            _ => return None,
        };
        (num(9, 11)?, num(11, 13)?, num(13, 15)?, utc)
    };
    let civil = CivilDateTime { year, month, day, hour, minute, second };
    UtcTimestamp::from_civil(civil, 0)?;
    Some((civil, date_only, utc))
}

// ---------------------------------------------------------------------------------------------
// Time zones

#[derive(Default)]
struct TimeZone {
    tzid: String,
    observances: Vec<Observance>,
}

/// One `STANDARD`/`DAYLIGHT` block. `rule: Err(())` marks a recurrence this reader does not
/// understand: the whole zone is then treated as unknown rather than guessed.
struct Observance {
    onset: Option<CivilDateTime>,
    offset_from: Option<i32>,
    offset_to: Option<i32>,
    rule: Result<Option<YearlyRule>, ()>,
}

struct YearlyRule {
    month: u32,
    nth: i32,
    weekday: u32,
    until: Option<UtcTimestamp>,
}

#[derive(Default)]
struct ObservanceDraft {
    onset: Option<String>,
    offset_from: Option<String>,
    offset_to: Option<String>,
    rrule: Option<String>,
    extra_rules: bool,
}

impl ObservanceDraft {
    fn apply(&mut self, cl: &ContentLine) {
        match cl.name.as_str() {
            "DTSTART" => self.onset = Some(cl.value.trim().to_owned()),
            "TZOFFSETFROM" => self.offset_from = Some(cl.value.trim().to_owned()),
            "TZOFFSETTO" => self.offset_to = Some(cl.value.trim().to_owned()),
            "RRULE" if self.rrule.is_none() => self.rrule = Some(clean(&cl.value, MAX_SHORT_TEXT)),
            "RRULE" | "RDATE" => self.extra_rules = true,
            _ => {}
        }
    }

    fn finish(self) -> Observance {
        let onset = self.onset.and_then(|v| parse_civil(&v, false)).filter(|(_, d, _)| !d).map(|(c, _, _)| c);
        let rule = match (&self.rrule, self.extra_rules) {
            (_, true) => Err(()),
            (None, false) => Ok(None),
            (Some(r), false) => parse_yearly_rule(r).map(Some).ok_or(()),
        };
        Observance {
            onset,
            offset_from: self.offset_from.as_deref().and_then(parse_offset),
            offset_to: self.offset_to.as_deref().and_then(parse_offset),
            rule,
        }
    }
}

/// `FREQ=YEARLY;BYMONTH=m;BYDAY=±nDD` (or `BYDAY=DD;BYSETPOS=±n`), optional `UNTIL`.
fn parse_yearly_rule(rule: &str) -> Option<YearlyRule> {
    let (mut freq, mut month, mut byday, mut setpos, mut until) = (None, None, None, None, None);
    for part in rule.split(';') {
        let (k, v) = part.split_once('=')?;
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => freq = Some(v.trim().to_ascii_uppercase()),
            "BYMONTH" => month = v.trim().parse::<u32>().ok().filter(|m| (1..=12).contains(m)),
            "BYDAY" => byday = Some(v.trim().to_ascii_uppercase()),
            "BYSETPOS" => setpos = v.trim().parse::<i32>().ok(),
            "UNTIL" => {
                let (civil, date_only, _) = parse_civil(v.trim(), false)?;
                until = Some(UtcTimestamp::from_civil(civil, 0)?.saturating_add_millis(if date_only { MILLIS_PER_DAY } else { 0 }));
            }
            "INTERVAL" if v.trim() == "1" => {}
            "WKST" => {}
            _ => return None,
        }
    }
    if freq.as_deref() != Some("YEARLY") {
        return None;
    }
    let byday = byday?;
    let day_name = byday.get(byday.len().checked_sub(2)?..)?;
    let weekday = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"].iter().position(|d| *d == day_name)?;
    let prefix = byday.get(..byday.len() - 2)?;
    let nth = if prefix.is_empty() { setpos? } else { prefix.trim_start_matches('+').parse::<i32>().ok()? };
    if nth == 0 || nth.unsigned_abs() > 5 {
        return None;
    }
    Some(YearlyRule { month: month?, nth, weekday: u32::try_from(weekday).ok()?, until })
}

/// `±hhmm[ss]` → minutes east of UTC.
fn parse_offset(value: &str) -> Option<i32> {
    let (sign, digits) = if let Some(d) = value.strip_prefix('+') {
        (1, d)
    } else {
        (-1, value.strip_prefix('-')?)
    };
    if !(digits.len() == 4 || digits.len() == 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i32 = digits.get(0..2)?.parse().ok()?;
    let m: i32 = digits.get(2..4)?.parse().ok()?;
    (h <= 23 && m <= 59).then_some(sign * (h * 60 + m))
}

/// The minutes since the epoch at which `civil` would be read as UTC: a sortable key for wall-clock times.
fn local_key(civil: CivilDateTime) -> Option<i64> {
    UtcTimestamp::from_civil(civil, 0).map(UtcTimestamp::as_millis)
}

/// 0 = Sunday … 6 = Saturday (1970-01-01 was a Thursday).
fn weekday(year: i64, month: u32, day: u32) -> Option<u32> {
    let millis = local_key(CivilDateTime { year, month, day, hour: 0, minute: 0, second: 0 })?;
    u32::try_from((millis.div_euclid(MILLIS_PER_DAY) + 4).rem_euclid(7)).ok()
}

/// The day of the `nth` (`-1` = last) `wd` of a month.
fn nth_weekday(year: i64, month: u32, nth: i32, wd: u32) -> Option<u32> {
    let dim = days_in_month(year, month);
    let weeks = nth.unsigned_abs().checked_sub(1)? * 7;
    if nth > 0 {
        let first = weekday(year, month, 1)?;
        let day = 1 + (wd + 7 - first) % 7 + weeks;
        (day <= dim).then_some(day)
    } else {
        let last = weekday(year, month, dim)?;
        dim.checked_sub((last + 7 - wd) % 7 + weeks).filter(|d| *d >= 1)
    }
}

impl Observance {
    /// The wall-clock key of the latest onset at or before `key` (a local time in `year`).
    fn latest_onset(&self, year: i64, key: i64) -> Option<i64> {
        let onset = self.onset?;
        let start = local_key(onset)?;
        let mut best = (start <= key).then_some(start);
        let Ok(Some(rule)) = &self.rule else { return best };
        let mut years = vec![year, year - 1];
        if let Some(until) = rule.until {
            let y = until.to_civil().year;
            years.extend([y, y - 1]);
        }
        for y in years {
            if y < onset.year {
                continue;
            }
            let Some(day) = nth_weekday(y, rule.month, rule.nth, rule.weekday) else { continue };
            let Some(k) = local_key(CivilDateTime { year: y, month: rule.month, day, ..onset }) else { continue };
            let in_force = rule.until.is_none_or(|u| {
                k - i64::from(self.offset_from.unwrap_or(0)) * MILLIS_PER_MINUTE <= u.as_millis()
            });
            if k >= start && k <= key && in_force && best.is_none_or(|b| k > b) {
                best = Some(k);
            }
        }
        best
    }
}

impl TimeZone {
    /// The UTC offset in force at local time `civil`, if every observance is understood.
    fn offset_at(&self, civil: CivilDateTime) -> Option<i32> {
        if self.observances.is_empty() || self.observances.iter().any(|o| o.rule.is_err() || o.offset_to.is_none()) {
            return None;
        }
        let key = local_key(civil)?;
        let mut latest: Option<(i64, i32)> = None;
        let mut earliest: Option<(i64, i32)> = None;
        for o in &self.observances {
            let (Some(onset), Some(to)) = (o.onset.and_then(local_key), o.offset_to) else { continue };
            if earliest.is_none_or(|(e, _)| onset < e) {
                earliest = Some((onset, o.offset_from.unwrap_or(to)));
            }
            if let Some(k) = o.latest_onset(civil.year, key)
                && latest.is_none_or(|(l, _)| k > l)
            {
                latest = Some((k, to));
            }
        }
        latest.or(earliest).map(|(_, offset)| offset)
    }
}

/// Zones seen in invitations without a `VTIMEZONE` (no daylight saving in any of them).
const KNOWN_ZONES: &[(&str, i32)] = &[
    ("Asia/Ho_Chi_Minh", 420),
    ("Asia/Saigon", 420),
    ("Asia/Bangkok", 420),
    ("Asia/Jakarta", 420),
    ("Asia/Phnom_Penh", 420),
    ("Asia/Vientiane", 420),
    ("SE Asia Standard Time", 420),
    ("Etc/GMT-7", 420),
    ("UTC", 0),
    ("Etc/UTC", 0),
    ("GMT", 0),
    ("Etc/GMT", 0),
    ("Asia/Singapore", 480),
    ("Asia/Shanghai", 480),
    ("Asia/Hong_Kong", 480),
    ("Asia/Kuala_Lumpur", 480),
    ("Asia/Manila", 480),
    ("Asia/Taipei", 480),
    ("China Standard Time", 480),
    ("Singapore Standard Time", 480),
    ("Asia/Tokyo", 540),
    ("Asia/Seoul", 540),
    ("Tokyo Standard Time", 540),
    ("Korea Standard Time", 540),
    ("Asia/Kolkata", 330),
    ("Asia/Calcutta", 330),
    ("India Standard Time", 330),
];

/// The offset of zone `tzid` at local time `civil`: the object's own `VTIMEZONE` first, then the table.
fn zone_offset(zones: &[TimeZone], tzid: &str, civil: CivilDateTime) -> Option<i32> {
    let own = zones.iter().find(|z| z.tzid == tzid).or_else(|| zones.iter().find(|z| z.tzid.eq_ignore_ascii_case(tzid)));
    if let Some(zone) = own {
        return zone.offset_at(civil);
    }
    let id = tzid.trim().trim_start_matches('/');
    KNOWN_ZONES.iter().find(|(name, _)| name.eq_ignore_ascii_case(id)).map(|(_, offset)| *offset)
}

// ---------------------------------------------------------------------------------------------
// Writing

fn utc_stamp(t: UtcTimestamp) -> String {
    let c = t.to_civil();
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", c.year, c.month, c.day, c.hour, c.minute, c.second)
}

fn time_line(name: &str, t: &CalendarTime) -> String {
    let local = format!("{:04}{:02}{:02}T{:02}{:02}{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second);
    if t.date_only {
        format!("{name};VALUE=DATE:{:04}{:02}{:02}", t.year, t.month, t.day)
    } else if let Some(utc) = t.utc {
        format!("{name}:{}", utc_stamp(utc))
    } else if let Some(tzid) = &t.tzid {
        format!("{name};TZID={}:{local}", param_value(tzid))
    } else {
        format!("{name}:{local}")
    }
}

fn address_line(name: &str, address: &EmailAddress, partstat: Option<PartStat>) -> String {
    let mut line = name.to_owned();
    if let Some(p) = partstat {
        line.push_str(";PARTSTAT=");
        line.push_str(partstat_name(p));
    }
    if let Some(cn) = address.name.as_deref().filter(|n| !n.trim().is_empty()) {
        line.push_str(";CN=");
        line.push_str(&param_value(cn));
    }
    let addr: String = address
        .addr
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace() && !matches!(c, '"' | '<' | '>' | ',' | ';' | ':' | '\\'))
        .take(MAX_ADDRESS)
        .collect();
    line.push_str(":mailto:");
    line.push_str(&addr);
    line
}

/// A parameter value, always quoted; quotes and control characters removed.
fn param_value(value: &str) -> String {
    let inner: String = value.chars().filter(|c| !c.is_control() && *c != '"' && !is_bidi_or_invisible(*c)).take(256).collect();
    format!("\"{inner}\"")
}

/// A TEXT value escaped (RFC 5545 §3.3.11); every other control character dropped.
fn escape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Appends `line` folded at 75 octets on character boundaries, ended by CRLF.
fn push_folded(out: &mut String, line: &str) {
    let mut width = 0_usize;
    for c in line.chars() {
        if width + c.len_utf8() > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += c.len_utf8();
    }
    out.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn utc(y: i64, mo: u32, d: u32, h: u32, mi: u32) -> UtcTimestamp {
        UtcTimestamp::from_civil(CivilDateTime { year: y, month: mo, day: d, hour: h, minute: mi, second: 0 }, 0).unwrap()
    }

    fn wrap(body: &str) -> String {
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\n{body}END:VCALENDAR\r\n")
    }

    const OUTLOOK_INVITE: &str = "BEGIN:VCALENDAR\r\n\
METHOD:REQUEST\r\n\
PRODID:Microsoft Exchange Server 2010\r\n\
VERSION:2.0\r\n\
BEGIN:VTIMEZONE\r\n\
TZID:SE Asia Standard Time\r\n\
BEGIN:STANDARD\r\n\
DTSTART:16010101T000000\r\n\
TZOFFSETFROM:+0700\r\n\
TZOFFSETTO:+0700\r\n\
END:STANDARD\r\n\
BEGIN:DAYLIGHT\r\n\
DTSTART:16010101T000000\r\n\
TZOFFSETFROM:+0700\r\n\
TZOFFSETTO:+0700\r\n\
END:DAYLIGHT\r\n\
END:VTIMEZONE\r\n\
BEGIN:VEVENT\r\n\
ORGANIZER;CN=\"Trần Thị B\":mailto:tran.b@vietsoft.vn\r\n\
ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=\"Nguyễn\r\n  Văn A\":mailto:nguyen.a@vietsoft.vn\r\n\
DESCRIPTION;LANGUAGE=vi-VN:Nội dung:\\n- Demo\\, review\\; kế hoạch\r\n\
UID:040000008200E00074C5B7101A82E00800000000\r\n\
SUMMARY;LANGUAGE=vi-VN:Họp Sprint 12\r\n\
DTSTART;TZID=SE Asia Standard Time:20261210T140000\r\n\
DTEND;TZID=SE Asia Standard Time:20261210T150000\r\n\
SEQUENCE:0\r\n\
LOCATION;LANGUAGE=vi-VN:Phòng họp 3\r\n\
BEGIN:VALARM\r\n\
DESCRIPTION:REMINDER\r\n\
TRIGGER;RELATED=START:-PT15M\r\n\
ACTION:DISPLAY\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    #[test]
    fn outlook_invitation_in_se_asia_time_resolves_to_ict() {
        let cal = parse_calendar(OUTLOOK_INVITE.as_bytes()).unwrap();
        assert_eq!(cal.method, Some(ItipMethod::Request));
        let [event] = cal.events.as_slice() else { panic!("one event") };
        assert_eq!(event.summary, "Họp Sprint 12");
        assert_eq!(event.location.as_deref(), Some("Phòng họp 3"));
        assert_eq!(event.description.as_deref(), Some("Nội dung:\n- Demo, review; kế hoạch"), "VALARM text ignored");
        assert_eq!(event.start.utc, Some(utc(2026, 12, 10, 7, 0)));
        assert_eq!(event.end.as_ref().and_then(|e| e.utc), Some(utc(2026, 12, 10, 8, 0)));
        assert_eq!(event.start.tzid.as_deref(), Some("SE Asia Standard Time"));
        let organizer = event.organizer.as_ref().unwrap();
        assert_eq!((organizer.addr.as_str(), organizer.name.as_deref()), ("tran.b@vietsoft.vn", Some("Trần Thị B")));
        let [me] = event.attendees.as_slice() else { panic!("one attendee") };
        assert_eq!(me.address.addr, "nguyen.a@vietsoft.vn");
        assert_eq!(me.address.name.as_deref(), Some("Nguyễn Văn A"), "folded quoted CN joined");
        assert_eq!(me.partstat, PartStat::NeedsAction);
        assert!(me.rsvp);
    }

    const BERLIN: &str = "BEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\n\
BEGIN:DAYLIGHT\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nDTSTART:19700329T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\n\
BEGIN:STANDARD\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nDTSTART:19701025T030000\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\n\
END:VTIMEZONE\r\n";

    fn single_start(body: &str) -> CalendarTime {
        let cal = parse_calendar(wrap(body).as_bytes()).unwrap();
        let [event] = cal.events.as_slice() else { panic!("one event in {body}") };
        event.start.clone()
    }

    #[test]
    fn daylight_rules_pick_summer_and_winter_offsets() {
        let summer = single_start(&format!("{BERLIN}BEGIN:VEVENT\r\nUID:s\r\nDTSTART;TZID=Europe/Berlin:20260701T100000\r\nEND:VEVENT\r\n"));
        assert_eq!(summer.utc, Some(utc(2026, 7, 1, 8, 0)));
        let winter = single_start(&format!("{BERLIN}BEGIN:VEVENT\r\nUID:w\r\nDTSTART;TZID=Europe/Berlin:20261201T100000\r\nEND:VEVENT\r\n"));
        assert_eq!(winter.utc, Some(utc(2026, 12, 1, 9, 0)));
        // The day after the 2026 switch (last Sunday of March = 29th).
        let switch = single_start(&format!("{BERLIN}BEGIN:VEVENT\r\nUID:x\r\nDTSTART;TZID=Europe/Berlin:20260330T100000\r\nEND:VEVENT\r\n"));
        assert_eq!(switch.utc, Some(utc(2026, 3, 30, 8, 0)));
        let before = single_start(&format!("{BERLIN}BEGIN:VEVENT\r\nUID:y\r\nDTSTART;TZID=Europe/Berlin:20260328T100000\r\nEND:VEVENT\r\n"));
        assert_eq!(before.utc, Some(utc(2026, 3, 28, 9, 0)));
    }

    #[test]
    fn utc_floating_date_only_table_and_unknown_zones() {
        let z = single_start("BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261210T070000Z\r\nEND:VEVENT\r\n");
        assert_eq!((z.utc, z.tzid), (Some(utc(2026, 12, 10, 7, 0)), None));
        let floating = single_start("BEGIN:VEVENT\r\nUID:b\r\nDTSTART:20261210T140000\r\nEND:VEVENT\r\n");
        assert_eq!((floating.utc, floating.hour), (None, 14));
        let day = single_start("BEGIN:VEVENT\r\nUID:c\r\nDTSTART;VALUE=DATE:20261210\r\nEND:VEVENT\r\n");
        assert!(day.date_only && day.utc.is_none());
        let table = single_start("BEGIN:VEVENT\r\nUID:d\r\nDTSTART;TZID=/Asia/Ho_Chi_Minh:20261210T140000\r\nEND:VEVENT\r\n");
        assert_eq!(table.utc, Some(utc(2026, 12, 10, 7, 0)));
        let unknown = single_start("BEGIN:VEVENT\r\nUID:e\r\nDTSTART;TZID=Mars/Olympus:20261210T140000\r\nEND:VEVENT\r\n");
        assert_eq!((unknown.utc, unknown.tzid.as_deref()), (None, Some("Mars/Olympus")));
        let odd_rule = "BEGIN:VTIMEZONE\r\nTZID:Odd\r\nBEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=MONTHLY;BYMONTHDAY=1\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n";
        let odd = single_start(&format!("{odd_rule}BEGIN:VEVENT\r\nUID:f\r\nDTSTART;TZID=Odd:20261210T140000\r\nEND:VEVENT\r\n"));
        assert_eq!(odd.utc, None, "a rule we cannot evaluate is not guessed");
    }

    #[test]
    fn events_without_uid_or_start_are_skipped_and_lf_only_works() {
        let text = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART:20261210T070000Z\nEND:VEVENT\nBEGIN:VEVENT\nUID:no-start\nEND:VEVENT\nBEGIN:VEVENT\nUID:ok\nDTSTART:20261210T070000Z\nSUMMARY:Gặp\n mặt\nEND:VEVENT\nEND:VCALENDAR\n";
        let cal = parse_calendar(text.as_bytes()).unwrap();
        assert_eq!(cal.method, None);
        let [event] = cal.events.as_slice() else { panic!("one event") };
        assert_eq!((event.uid.as_str(), event.summary.as_str()), ("ok", "Gặpmặt"));
    }

    #[test]
    fn limits_and_malformed_objects_are_refused() {
        let too_big = vec![b'A'; MAX_CALENDAR_BYTES + 1];
        assert_eq!(parse_calendar(&too_big), Err(too_large()));
        let many: String = (0..=MAX_EVENTS).map(|i| format!("BEGIN:VEVENT\r\nUID:{i}\r\nDTSTART:20261210T070000Z\r\nEND:VEVENT\r\n")).collect();
        assert_eq!(parse_calendar(wrap(&many).as_bytes()), Err(too_large()));
        let deep = format!("{}{}", "BEGIN:X\r\n".repeat(MAX_NESTING), "END:X\r\n".repeat(MAX_NESTING));
        assert_eq!(parse_calendar(wrap(&deep).as_bytes()), Err(too_large()));
        assert_eq!(parse_calendar(b"BEGIN:VEVENT\r\nEND:VEVENT\r\n"), Err(invalid()), "no VCALENDAR");
        assert_eq!(parse_calendar(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nEND:VCALENDAR\r\n"), Err(invalid()));
        assert_eq!(parse_calendar(b"BEGIN:VCALENDAR\r\n"), Err(invalid()));
        assert_eq!(parse_calendar(b"just text"), Err(invalid()));
    }

    fn sample_event() -> CalendarEvent {
        let cal = parse_calendar(OUTLOOK_INVITE.as_bytes()).unwrap();
        cal.events.into_iter().next().unwrap()
    }

    #[test]
    fn reply_round_trips_and_lines_are_folded() {
        let event = sample_event();
        let me = EmailAddress::with_name("Nguyễn Văn A", "nguyen.a@vietsoft.vn");
        let text = rsvp_reply(&event, &me, RsvpResponse::Accepted, utc(2026, 12, 9, 10, 0));
        for line in text.split("\r\n") {
            assert!(line.len() <= 75, "{line}");
        }
        assert!(text.contains("METHOD:REPLY\r\n") && text.contains("DTSTAMP:20261209T100000Z\r\n"));
        assert!(text.contains("DTSTART:20261210T070000Z\r\n"), "times written as UTC, never raw text");
        let back = parse_calendar(text.as_bytes()).unwrap();
        assert_eq!(back.method, Some(ItipMethod::Reply));
        let [reply] = back.events.as_slice() else { panic!("one event") };
        assert_eq!((reply.uid.as_str(), reply.summary.as_str()), (event.uid.as_str(), "Họp Sprint 12"));
        assert_eq!(reply.start.utc, event.start.utc);
        assert_eq!(reply.organizer.as_ref().map(|o| o.addr.as_str()), Some("tran.b@vietsoft.vn"));
        let [att] = reply.attendees.as_slice() else { panic!("one attendee") };
        assert_eq!((att.address.addr.as_str(), att.partstat), ("nguyen.a@vietsoft.vn", PartStat::Accepted));
        assert_eq!(att.address.name.as_deref(), Some("Nguyễn Văn A"));
    }

    #[test]
    fn hostile_values_cannot_add_lines_to_the_reply() {
        let mut event = sample_event();
        event.summary = "Họp\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:evil@x.test\nX".to_owned();
        event.uid = "u1\r;METHOD:CANCEL".to_owned();
        event.organizer = Some(EmailAddress::with_name("B\"\r\n:mailto:evil@x.test", "tran.b@vietsoft.vn\r\nX-EVIL:1"));
        event.start.utc = None;
        event.start.tzid = Some("Zone\"\r\nX-EVIL:1".to_owned());
        let text = rsvp_reply(&event, &EmailAddress::new("nguyen.a@vietsoft.vn"), RsvpResponse::Declined, utc(2026, 1, 1, 0, 0));
        let unfolded = unfold(&text);
        assert!(!unfolded.iter().any(|l| l.starts_with("X-EVIL") || l.starts_with("METHOD:CANCEL")), "{text}");
        assert_eq!(unfolded.iter().filter(|l| l.starts_with("ATTENDEE")).count(), 1);
        let back = parse_calendar(text.as_bytes()).unwrap();
        assert_eq!(back.method, Some(ItipMethod::Reply));
        assert_eq!(back.events.first().map(|e| e.attendees.len()), Some(1), "{text}");
    }

    #[test]
    fn nth_weekday_and_offsets() {
        assert_eq!(nth_weekday(2026, 3, -1, 0), Some(29));
        assert_eq!(nth_weekday(2026, 10, -1, 0), Some(25));
        assert_eq!(nth_weekday(2026, 3, 2, 0), Some(8), "US: second Sunday of March");
        assert_eq!(nth_weekday(2026, 2, 5, 0), None);
        assert_eq!(parse_offset("+0700"), Some(420));
        assert_eq!(parse_offset("-043000"), Some(-270));
        assert_eq!(parse_offset("0700"), None);
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
            let _ = parse_calendar(&bytes);
        }

        #[test]
        fn calendar_shaped_noise_never_panics(
            lines in proptest::collection::vec(
                prop_oneof![
                    Just("BEGIN:VCALENDAR".to_owned()), Just("END:VCALENDAR".to_owned()),
                    Just("BEGIN:VEVENT".to_owned()), Just("END:VEVENT".to_owned()),
                    Just("BEGIN:VTIMEZONE".to_owned()), Just("END:VTIMEZONE".to_owned()),
                    Just("BEGIN:DAYLIGHT".to_owned()), Just("END:DAYLIGHT".to_owned()),
                    "[A-Z;=:\"\\\\,+ 0-9TZ-]{0,40}",
                    "DTSTART(;TZID=[A-Za-z/]{0,8})?:[0-9TZ]{0,16}",
                    "RRULE:FREQ=YEARLY;BYMONTH=[0-9]{1,2};BYDAY=[-+]?[0-9]?(SU|MO|XX)",
                    "TZOFFSET(TO|FROM):[-+][0-9]{2,6}",
                    "(ATTENDEE|ORGANIZER)(;CN=\"[^\"]{0,8}\")?:(mailto:)?[a-z@.]{0,12}",
                ],
                0..40,
            )
        ) {
            if let Ok(cal) = parse_calendar(lines.join("\r\n").as_bytes()) {
                for event in &cal.events {
                    let _ = rsvp_reply(event, &EmailAddress::new("a@b.vn"), RsvpResponse::Tentative, UtcTimestamp::from_millis(0));
                }
            }
        }
    }
}
