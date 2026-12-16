//! The structured query language: `subject:"bao cao" from:ketoan@company.example has:attachment
//! is:unread after:2026-11-01 before:2026-12-01 -quang`.
//!
//! - Every term must match; `-` in front of a term (`-quang`, `-from:shop`, `-"bao gia"`,
//!   `-has:attachment`) leaves out what it matches.
//! - A word matches the start of a word, ignoring case and accents (`hop` finds "Hợp đồng").
//!   Words in double quotes are a phrase: one after another (`"bao cao"` finds "Báo cáo tháng
//!   11" but not "cáo báo"). Inside quotes `\"` is a quote and `\\` a backslash; what is in
//!   quotes is text even when it reads like an operator (`"is:unread"`).
//! - Operators: `from:` `to:` `cc:` `subject:` `body:` `filename:`, `has:attachment`,
//!   `is:unread` `is:read` `is:starred` (`is:flagged`), `after:` `before:` with `2026-11-01`,
//!   `2026/11/01` or the Vietnamese order `1/11/2026`, or a day in words (`today`, `yesterday`,
//!   `"this week"`, `"last week"`, `"this month"`, `"last month"`, `"this year"`, `"last year"`
//!   and the Vietnamese `"hôm nay"`, `"hôm qua"`, `"tuần này"`, `"tuần trước"`, `"tháng này"`,
//!   `"tháng trước"`, `"năm nay"`, `"năm ngoái"`), and Gmail's `newer_than:` / `older_than:`
//!   with `7d`, `2w`, `3m`, `1y`. A space after the colon is allowed (`from: lan`).
//! - Unknown operators and malformed dates are not dropped: the whole word becomes text, which
//!   the user then sees matching nothing rather than everything. Text with no letters or digits
//!   in it (`-`, `@`) asks for nothing.
//! - At most [`MAX_QUERY_CHARS`] characters and [`MAX_TERMS`] words are read.

use vietmail_core_types::{CivilDateTime, UtcTimestamp};

use crate::{Field, normalize, tokenize};

/// Longest query read, in characters; the rest is ignored.
pub const MAX_QUERY_CHARS: usize = 2_000;
/// Most words read; the rest are ignored.
pub const MAX_TERMS: usize = 64;

const DAY_MS: i64 = 86_400_000;

/// One condition; a [`Query`] matches a message when every term does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    /// Every word prefix-matches a word of any field.
    Text(Vec<String>),
    /// Every word prefix-matches a word of this field.
    In(Field, Vec<String>),
    /// The words one after another (the last one a prefix), in any field (`None`) or in one.
    Phrase(Option<Field>, Vec<String>),
    HasAttachment,
    Unread,
    Read,
    /// Starred (Gmail) / flagged (IMAP `\Flagged`, JMAP `$flagged`).
    Starred,
    /// Received at or after this instant.
    After(UtcTimestamp),
    /// Received strictly before this instant.
    Before(UtcTimestamp),
    /// Everything the inner term does not match.
    Not(Box<Term>),
}

/// A parsed query: the conjunction of its terms. An empty query matches everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<Term>,
    /// For each term, its text as the user typed it (case and accents kept, quotes and the
    /// operator removed), for a server's search; empty for flags and dates.
    raw: Vec<String>,
}

impl Query {
    /// Each term with its text as typed (see [`Query::terms`]).
    pub fn terms_with_raw(&self) -> impl Iterator<Item = (&Term, &str)> {
        self.terms.iter().zip(self.raw.iter().map(String::as_str))
    }

    /// Whether one attachment matches all free-text and attachment-specific terms (negated
    /// terms are about the message and are left out here).
    #[must_use]
    pub fn matches_attachment(&self, name: &str, text: &str) -> bool {
        let names = tokenize(name);
        let tokens = tokenize(text);
        let none: &[String] = &[];
        let mut terms = self
            .terms
            .iter()
            .filter_map(|term| match term {
                Term::Text(words) => Some((words, false, names.as_slice(), tokens.as_slice())),
                Term::In(Field::Attachment, words) => Some((words, false, names.as_slice(), none)),
                Term::In(Field::AttachmentText, words) => Some((words, false, none, tokens.as_slice())),
                Term::Phrase(None, words) => Some((words, true, names.as_slice(), tokens.as_slice())),
                Term::Phrase(Some(Field::Attachment), words) => Some((words, true, names.as_slice(), none)),
                Term::Phrase(Some(Field::AttachmentText), words) => Some((words, true, none, tokens.as_slice())),
                _ => None,
            })
            .peekable();
        terms.peek().is_some()
            && terms.all(|(words, phrase, name, text)| {
                if phrase {
                    phrase_in(name, words) || phrase_in(text, words)
                } else {
                    words.iter().all(|word| name.iter().chain(text).any(|t| t.starts_with(word.as_str())))
                }
            })
    }
}

/// Whether `words` stand one after another in `tokens`, the last one as a prefix.
fn phrase_in(tokens: &[String], words: &[String]) -> bool {
    let Some((last, init)) = words.split_last() else { return false };
    tokens.windows(words.len()).any(|w| {
        w.split_last().is_some_and(|(wl, wi)| wl.starts_with(last.as_str()) && wi.iter().zip(init).all(|(a, b)| a == b))
    })
}

/// Parses user input. `utc_offset_minutes` is the user's time zone, so `after:2026-11-01`
/// means local midnight (UTC+7 in Vietnam: `420`). Days in words (`after:today`) need the
/// current time: without it ([`parse_query_at`]) they are text.
#[must_use]
pub fn parse_query(input: &str, utc_offset_minutes: i32) -> Query {
    parse(input, utc_offset_minutes, None)
}

/// [`parse_query`] made at `now`, so `after:today`, `before:"tuần này"` and `newer_than:7d`
/// resolve.
#[must_use]
pub fn parse_query_at(input: &str, utc_offset_minutes: i32, now: UtcTimestamp) -> Query {
    parse(input, utc_offset_minutes, Some(now))
}

fn parse(input: &str, offset: i32, now: Option<UtcTimestamp>) -> Query {
    let clock = Clock { offset, now };
    let mut query = Query::default();
    for word in scan(input) {
        let (term, raw) =
            match word.operator.as_ref().and_then(|(key, value)| operator_term(key, value, word.value_quoted, clock)) {
                Some(found) => found,
                None => {
                    // Text: the whole word, the operator's key included when it was not one.
                    let text = match &word.operator {
                        Some((key, value)) => format!("{key}:{value}"),
                        None => word.text.clone(),
                    };
                    let tokens = tokenize(&text);
                    if tokens.is_empty() {
                        continue;
                    }
                    let quoted = word.operator.is_none() && word.quoted;
                    let term = if quoted && tokens.len() > 1 { Term::Phrase(None, tokens) } else { Term::Text(tokens) };
                    (term, text)
                }
            };
        query.terms.push(if word.negate { Term::Not(Box::new(term)) } else { term });
        query.raw.push(raw);
    }
    query
}

#[derive(Clone, Copy)]
struct Clock {
    offset: i32,
    now: Option<UtcTimestamp>,
}

/// One word of a query, after quotes and escapes.
#[derive(Debug, PartialEq, Eq)]
struct Word {
    /// The word, quotes removed (without its `-`).
    text: String,
    negate: bool,
    /// The whole word was in quotes: it is text, never an operator.
    quoted: bool,
    /// `key` and value of `key:value`, when the key was outside quotes.
    operator: Option<(String, String)>,
    /// The operator's value was in quotes (`subject:"bao cao"`): a phrase.
    value_quoted: bool,
}

/// A token: its text with quotes removed, and where in that text the first quote began.
fn tokens(input: &str) -> Vec<(String, Option<usize>)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote_at = None;
    let mut quoted = false;
    let mut chars = input.chars().take(MAX_QUERY_CHARS).peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && quoted
            && let Some(escaped) = chars.next_if(|n| matches!(n, '"' | '\\'))
        {
            cur.push(escaped);
            continue;
        }
        if c.is_whitespace() && !quoted {
            if !cur.is_empty() || quote_at.is_some() {
                out.push((std::mem::take(&mut cur), quote_at.take()));
            }
            continue;
        }
        if c == '"' {
            quoted = !quoted;
            quote_at.get_or_insert(cur.len());
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() || quote_at.is_some() {
        out.push((cur, quote_at));
    }
    out
}

const OPERATORS: &[&str] =
    &["from", "to", "cc", "subject", "body", "filename", "has", "is", "after", "before", "newer_than", "older_than"];

fn is_operator(key: &str) -> bool {
    OPERATORS.iter().any(|k| k.eq_ignore_ascii_case(key))
}

/// The words of a query: quotes, `-` and `key:value` (also `key: value`) sorted out.
fn scan(input: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut tokens = tokens(input).into_iter().peekable();
    while let Some((text, quote_at)) = tokens.next() {
        if words.len() == MAX_TERMS {
            break;
        }
        // A `-` before anything, outside quotes, negates.
        let negate = text.starts_with('-') && quote_at != Some(0) && (text.len() > 1 || quote_at.is_some());
        let (body, quote_at) = if negate { (text[1..].to_owned(), quote_at.map(|q| q - 1)) } else { (text, quote_at) };
        let quoted = quote_at == Some(0);
        let colon = body.find(':').filter(|&i| quote_at.is_none_or(|q| i < q) && is_operator(&body[..i]));
        let (operator, value_quoted) = match colon {
            None => (None, false),
            Some(i) if i + 1 == body.len() && quote_at.is_none() => {
                // `from: lan`: the value is the next word, unless that is an operator itself.
                let next = tokens.next_if(|(next, q)| {
                    !next
                        .split_once(':')
                        .is_some_and(|(k, _)| q.is_none_or(|q| k.len() < q) && is_operator(k.trim_start_matches('-')))
                });
                match next {
                    Some((value, q)) => (Some((body[..i].to_owned(), value)), q == Some(0)),
                    None => continue, // a key with nothing after it yet asks for nothing
                }
            }
            Some(i) => (Some((body[..i].to_owned(), body[i + 1..].to_owned())), quote_at.is_some()),
        };
        words.push(Word { text: body, negate, quoted, operator, value_quoted });
    }
    words
}

fn operator_term(key: &str, value: &str, value_quoted: bool, clock: Clock) -> Option<(Term, String)> {
    let field = |f: Field| {
        let tokens = tokenize(value);
        if tokens.is_empty() {
            None
        } else if value_quoted && tokens.len() > 1 {
            Some((Term::Phrase(Some(f), tokens), value.to_owned()))
        } else {
            Some((Term::In(f, tokens), value.to_owned()))
        }
    };
    let flag = |t: Term| Some((t, String::new()));
    let v = value.to_ascii_lowercase();
    match key.to_ascii_lowercase().as_str() {
        "from" => field(Field::From),
        "to" => field(Field::To),
        "cc" => field(Field::Cc),
        "subject" => field(Field::Subject),
        "body" => field(Field::Body),
        "filename" => field(Field::Attachment),
        "has" if matches!(v.as_str(), "attachment" | "attachments") => flag(Term::HasAttachment),
        "is" if v == "unread" => flag(Term::Unread),
        "is" if v == "read" => flag(Term::Read),
        "is" if matches!(v.as_str(), "starred" | "flagged") => flag(Term::Starred),
        "after" => day_start(value, clock).and_then(|t| flag(Term::After(t))),
        "before" => day_start(value, clock).and_then(|t| flag(Term::Before(t))),
        "newer_than" => ago(value, clock).and_then(|t| flag(Term::After(t))),
        "older_than" => ago(value, clock).and_then(|t| flag(Term::Before(t))),
        _ => None,
    }
}

/// The first instant of a day: a written date at local midnight, or the start of a day, week
/// (Monday), month or year named in words.
fn day_start(value: &str, clock: Clock) -> Option<UtcTimestamp> {
    if let Some(t) = local_midnight(value, clock.offset) {
        return Some(t);
    }
    let now = clock.now?;
    let local = now.saturating_add_millis(i64::from(clock.offset) * 60_000).to_civil();
    let midnight = |year: i64, month: u32, day: u32| {
        UtcTimestamp::from_civil(CivilDateTime { year, month, day, hour: 0, minute: 0, second: 0 }, clock.offset)
    };
    let today = midnight(local.year, local.month, local.day)?;
    // 1970-01-01 was a Thursday: days since then plus 3, mod 7, is 0 on a Monday.
    let local_days = today.as_millis().saturating_add(i64::from(clock.offset) * 60_000).div_euclid(DAY_MS);
    let monday = today.saturating_add_millis(-(local_days + 3).rem_euclid(7) * DAY_MS);
    let (last_month_year, last_month) =
        if local.month == 1 { (local.year - 1, 12) } else { (local.year, local.month - 1) };
    match normalize(value.trim()).as_str() {
        "today" | "hom nay" => Some(today),
        "yesterday" | "hom qua" => Some(today.saturating_add_millis(-DAY_MS)),
        "this week" | "tuan nay" => Some(monday),
        "last week" | "tuan truoc" => Some(monday.saturating_add_millis(-7 * DAY_MS)),
        "this month" | "thang nay" => midnight(local.year, local.month, 1),
        "last month" | "thang truoc" => midnight(last_month_year, last_month, 1),
        "this year" | "nam nay" => midnight(local.year, 1, 1),
        "last year" | "nam ngoai" | "nam truoc" => midnight(local.year - 1, 1, 1),
        _ => None,
    }
}

/// `now` minus `7d`, `2w`, `3m` (calendar months) or `1y`.
fn ago(value: &str, clock: Clock) -> Option<UtcTimestamp> {
    let now = clock.now?;
    let unit = value.chars().last()?.to_ascii_lowercase();
    let n: i64 = value.get(..value.len() - 1)?.parse().ok().filter(|n| (0..=10_000).contains(n))?;
    match unit {
        'd' => Some(now.saturating_add_millis(-n * DAY_MS)),
        'w' => Some(now.saturating_add_millis(-n * 7 * DAY_MS)),
        'm' | 'y' => {
            let months = if unit == 'y' { n * 12 } else { n };
            let shifted = now.saturating_add_millis(i64::from(clock.offset) * 60_000);
            let c = shifted.to_civil();
            let total = c.year * 12 + i64::from(c.month) - 1 - months;
            let (year, month) = (total.div_euclid(12), u32::try_from(total.rem_euclid(12)).ok()? + 1);
            (1..=c.day)
                .rev()
                .find_map(|day| UtcTimestamp::from_civil(CivilDateTime { year, month, day, ..c }, clock.offset))
        }
        _ => None,
    }
}

/// `YYYY-MM-DD`, `YYYY/MM/DD` or the Vietnamese `D/M/YYYY` (`D-M-YYYY`) at local midnight, as a
/// UTC instant.
fn local_midnight(date: &str, utc_offset_minutes: i32) -> Option<UtcTimestamp> {
    let parts: Vec<&str> = date.split(['-', '/']).collect();
    let [a, b, c] = parts.as_slice() else { return None };
    if ![a, b, c].iter().all(|p| !p.is_empty() && p.bytes().all(|x| x.is_ascii_digit())) {
        return None;
    }
    let (y, m, d) = if a.len() == 4 {
        (a, b, c)
    } else if c.len() == 4 && a.len() <= 2 {
        (c, b, a)
    } else {
        return None;
    };
    let civil = CivilDateTime {
        year: y.parse().ok()?,
        month: m.parse().ok()?,
        day: d.parse().ok()?,
        hour: 0,
        minute: 0,
        second: 0,
    };
    UtcTimestamp::from_civil(civil, utc_offset_minutes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn words(ws: &[&str]) -> Vec<String> {
        ws.iter().map(|w| (*w).to_owned()).collect()
    }

    fn not(t: Term) -> Term {
        Term::Not(Box::new(t))
    }

    #[test]
    fn spec_query_parses_into_every_operator() {
        let q = parse_query(
            r#"subject:"bao cao" from:ketoan@company.example has:attachment is:unread after:2026-11-01 before:2026-12-01"#,
            0,
        );
        assert_eq!(
            q.terms,
            vec![
                Term::Phrase(Some(Field::Subject), words(&["bao", "cao"])),
                Term::In(Field::From, words(&["ketoan", "company", "example"])),
                Term::HasAttachment,
                Term::Unread,
                Term::After(UtcTimestamp::from_unix_seconds(1_793_491_200)),
                Term::Before(UtcTimestamp::from_unix_seconds(1_796_083_200)),
            ]
        );
    }

    #[test]
    fn dates_respect_the_local_time_zone() {
        let utc = local_midnight("2026-11-01", 0).unwrap();
        let hanoi = local_midnight("2026-11-01", 420).unwrap();
        assert_eq!(utc.as_millis() - hanoi.as_millis(), 7 * 3_600_000);
        assert_eq!(local_midnight("1970-01-01", 0), Some(UtcTimestamp::from_millis(0)));
        assert_eq!(local_midnight("2024-02-29", 0).map(|t| t.as_unix_seconds()), Some(1_709_164_800));
    }

    #[test]
    fn vietnamese_day_month_year_order() {
        assert_eq!(local_midnight("1/11/2026", 420), local_midnight("2026-11-01", 420));
        assert_eq!(local_midnight("31-12-2026", 0), local_midnight("2026/12/31", 0));
        // Too many parts, a two-digit year or a day that does not exist: text.
        for bad in ["10/22/2026/1", "1/11/26", "31/2/2026", "2026-1-1-", "+1/1/2026"] {
            assert_eq!(local_midnight(bad, 0), None, "{bad}");
        }
    }

    #[test]
    fn malformed_operators_become_text() {
        assert_eq!(parse_query("after:2026-02-30", 0).terms, vec![Term::Text(words(&["after", "2026", "02", "30"]))]);
        assert_eq!(parse_query("has:nothing", 0).terms, vec![Term::Text(words(&["has", "nothing"]))]);
        assert_eq!(parse_query("is:spam", 0).terms, vec![Term::Text(words(&["is", "spam"]))]);
        assert_eq!(parse_query("lich:thi", 0).terms, vec![Term::Text(words(&["lich", "thi"]))]);
        assert!(parse_query("   ", 0).terms.is_empty());
        // Without the current time, days in words are text.
        assert_eq!(parse_query("after:today", 0).terms, vec![Term::Text(words(&["after", "today"]))]);
    }

    #[test]
    fn free_text_is_normalised() {
        assert_eq!(parse_query("Hợp Đ", 0).terms, vec![Term::Text(words(&["hop"])), Term::Text(words(&["d"]))]);
    }

    #[test]
    fn a_minus_negates_any_term() {
        let q = parse_query(r#"bao -quang -from:shop -"bao gia" -has:attachment -is:unread"#, 0);
        assert_eq!(
            q.terms,
            vec![
                Term::Text(words(&["bao"])),
                not(Term::Text(words(&["quang"]))),
                not(Term::In(Field::From, words(&["shop"]))),
                not(Term::Phrase(None, words(&["bao", "gia"]))),
                not(Term::HasAttachment),
                not(Term::Unread),
            ]
        );
        // A lone `-`, or one inside a word or inside quotes, is not a negation.
        assert!(parse_query("-", 0).terms.is_empty());
        assert_eq!(parse_query("e-mail", 0).terms, vec![Term::Text(words(&["e", "mail"]))]);
        assert_eq!(parse_query(r#""-is:unread""#, 0).terms, vec![Term::Phrase(None, words(&["is", "unread"]))]);
    }

    #[test]
    fn quoted_text_is_a_phrase_and_never_an_operator() {
        assert_eq!(parse_query(r#""Báo cáo""#, 0).terms, vec![Term::Phrase(None, words(&["bao", "cao"]))]);
        assert_eq!(parse_query(r#""hop""#, 0).terms, vec![Term::Text(words(&["hop"]))]);
        assert_eq!(parse_query(r#""is:unread""#, 0).terms, vec![Term::Phrase(None, words(&["is", "unread"]))]);
        assert_eq!(parse_query(r#"-"is:unread""#, 0).terms, vec![not(Term::Phrase(None, words(&["is", "unread"])))]);
        // A value in quotes belongs to its operator, whatever it reads like.
        assert_eq!(
            parse_query(r#"subject:"is:unread""#, 0).terms,
            vec![Term::Phrase(Some(Field::Subject), words(&["is", "unread"]))]
        );
        assert_eq!(
            parse_query(r#"subject: "is:unread""#, 0).terms,
            vec![Term::Phrase(Some(Field::Subject), words(&["is", "unread"]))]
        );
        // Escapes inside quotes; an unclosed quote runs to the end.
        assert_eq!(parse_query(r#""a \"b\" c\\d""#, 0).terms, vec![Term::Phrase(None, words(&["a", "b", "c", "d"]))]);
        assert_eq!(parse_query(r#""lich thi"#, 0).terms, vec![Term::Phrase(None, words(&["lich", "thi"]))]);
        assert!(parse_query(r#""""#, 0).terms.is_empty());
    }

    #[test]
    fn a_space_after_the_colon_is_allowed() {
        assert_eq!(parse_query("from: lan", 0).terms, vec![Term::In(Field::From, words(&["lan"]))]);
        assert_eq!(
            parse_query("from: \"Lan Anh\"", 0).terms,
            vec![Term::Phrase(Some(Field::From), words(&["lan", "anh"]))]
        );
        // Nothing after it yet, or another operator after it: the key asks for nothing.
        assert!(parse_query("from:", 0).terms.is_empty());
        assert_eq!(parse_query("from: is:unread", 0).terms, vec![Term::Unread]);
        assert_eq!(parse_query("-from: shop", 0).terms, vec![not(Term::In(Field::From, words(&["shop"])))]);
    }

    #[test]
    fn starred_and_attachment_spellings() {
        assert_eq!(
            parse_query("is:starred IS:Flagged has:attachments", 0).terms,
            vec![Term::Starred, Term::Starred, Term::HasAttachment]
        );
    }

    #[test]
    fn raw_text_keeps_what_the_user_typed() {
        let q = parse_query(r#"Hợp from:Lan subject:"Báo cáo" -quảng is:unread lich:thi"#, 0);
        let raw: Vec<&str> = q.terms_with_raw().map(|(_, r)| r).collect();
        assert_eq!(raw, ["Hợp", "Lan", "Báo cáo", "quảng", "", "lich:thi"]);
    }

    #[test]
    fn days_in_words_resolve_at_the_time_of_the_search() {
        // Wednesday 16 December 2026, 10:00 in Hanoi.
        let now = UtcTimestamp::from_civil(
            CivilDateTime { year: 2026, month: 12, day: 16, hour: 10, minute: 0, second: 0 },
            420,
        )
        .unwrap();
        let at = |q: &str| match parse_query_at(q, 420, now).terms.as_slice() {
            [Term::After(t) | Term::Before(t)] => *t,
            other => panic!("{q}: {other:?}"),
        };
        let day = |d: &str| local_midnight(d, 420).unwrap();
        assert_eq!(at("after:today"), day("2026-12-16"));
        assert_eq!(at(r#"after:"hôm nay""#), day("2026-12-16"));
        assert_eq!(at(r#"after:"hom qua""#), day("2026-12-15"));
        assert_eq!(at("before:yesterday"), day("2026-12-15"));
        assert_eq!(at(r#"after:"tuần này""#), day("2026-12-14"));
        assert_eq!(at(r#"after:"last week""#), day("2026-12-07"));
        assert_eq!(at(r#"after:"tháng này""#), day("2026-12-01"));
        assert_eq!(at(r#"after:"tháng trước""#), day("2026-11-01"));
        assert_eq!(at(r#"after:"năm nay""#), day("2026-01-01"));
        assert_eq!(at(r#"after:"năm ngoái""#), day("2025-01-01"));
        assert_eq!(at("newer_than:2d"), now.saturating_add_millis(-2 * DAY_MS));
        assert_eq!(at("older_than:1w"), now.saturating_add_millis(-7 * DAY_MS));
        // Calendar months, the day clamped to the shorter month.
        let may31 =
            UtcTimestamp::from_civil(CivilDateTime { year: 2026, month: 5, day: 31, hour: 0, minute: 0, second: 0 }, 0)
                .unwrap();
        let apr30 =
            UtcTimestamp::from_civil(CivilDateTime { year: 2026, month: 4, day: 30, hour: 0, minute: 0, second: 0 }, 0)
                .unwrap();
        assert_eq!(parse_query_at("newer_than:1m", 0, may31).terms, vec![Term::After(apr30)]);
        assert_eq!(parse_query_at("newer_than:1y", 0, may31).terms.len(), 1);
        assert_eq!(parse_query_at("newer_than:x", 0, now).terms, vec![Term::Text(words(&["newer", "than", "x"]))]);
        // Week starts on Monday, also on a Monday and a Sunday.
        let monday = UtcTimestamp::from_civil(
            CivilDateTime { year: 2026, month: 12, day: 14, hour: 0, minute: 30, second: 0 },
            420,
        )
        .unwrap();
        assert_eq!(parse_query_at("after:\"this week\"", 420, monday).terms, vec![Term::After(day("2026-12-14"))]);
        let sunday = UtcTimestamp::from_civil(
            CivilDateTime { year: 2026, month: 12, day: 20, hour: 23, minute: 59, second: 0 },
            420,
        )
        .unwrap();
        assert_eq!(parse_query_at("after:\"this week\"", 420, sunday).terms, vec![Term::After(day("2026-12-14"))]);
    }

    #[test]
    fn long_queries_are_cut() {
        let many = "a ".repeat(MAX_TERMS + 10);
        assert_eq!(parse_query(&many, 0).terms.len(), MAX_TERMS);
        let long = "x".repeat(MAX_QUERY_CHARS + 500);
        assert!(parse_query(&long, 0).terms.is_empty(), "one 2000-char word is longer than any indexed word");
    }

    #[test]
    fn attachment_phrases() {
        let q = parse_query(r#""hoc bong""#, 0);
        assert!(q.matches_attachment("quyet_dinh.pdf", "Quyết định cấp học bổng"));
        assert!(!q.matches_attachment("quyet_dinh.pdf", "học kỳ, bổng lộc"));
    }

    proptest! {
        #[test]
        fn parser_never_panics(s in any::<String>(), off in -900i32..900, now in -1_000_000_000_000i64..100_000_000_000_000) {
            let q = parse_query_at(&s, off, UtcTimestamp::from_millis(now));
            prop_assert!(q.terms.len() <= MAX_TERMS);
            prop_assert_eq!(q.terms.len(), q.terms_with_raw().count());
        }
    }
}
