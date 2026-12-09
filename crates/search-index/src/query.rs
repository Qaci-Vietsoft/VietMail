//! The structured query language: `subject:"bao cao" from:ketoan@company.example has:attachment
//! is:unread after:2026-11-01 before:2026-12-01`.

use vietmail_core_types::{CivilDateTime, UtcTimestamp};

use crate::{Field, tokenize};

/// One condition; a [`Query`] matches a message when every term does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    /// Every word prefix-matches a word of any field.
    Text(Vec<String>),
    /// Every word prefix-matches a word of this field.
    In(Field, Vec<String>),
    HasAttachment,
    Unread,
    Read,
    /// Received at or after this instant.
    After(UtcTimestamp),
    /// Received strictly before this instant.
    Before(UtcTimestamp),
}

/// A parsed query: the conjunction of its terms. An empty query matches everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<Term>,
}

impl Query {
    /// Whether one attachment matches all free-text and attachment-specific terms.
    #[must_use]
    pub fn matches_attachment(&self, name: &str, text: &str) -> bool {
        let names = tokenize(name);
        let tokens = tokenize(text);
        let mut terms = self
            .terms
            .iter()
            .filter_map(|term| match term {
                Term::Text(words) => Some((words, names.as_slice(), tokens.as_slice())),
                Term::In(Field::Attachment, words) => Some((words, names.as_slice(), &[][..])),
                Term::In(Field::AttachmentText, words) => Some((words, &[][..], tokens.as_slice())),
                _ => None,
            })
            .peekable();
        terms.peek().is_some()
            && terms.all(|(words, name, text)| words.iter().all(|word| name.iter().chain(text).any(|t| t.starts_with(word.as_str()))))
    }
}

/// Parses user input. `utc_offset_minutes` is the user's time zone, so `after:2026-11-01`
/// means local midnight (UTC+7 in Vietnam: `420`).
///
/// Unknown operators and malformed dates are not dropped silently: the whole word becomes free
/// text, which the user then sees matching nothing rather than everything.
#[must_use]
pub fn parse_query(input: &str, utc_offset_minutes: i32) -> Query {
    let mut terms = Vec::new();
    for word in split_words(input) {
        if let Some(term) = operator_term(&word, utc_offset_minutes) {
            terms.push(term);
        } else {
            let tokens = tokenize(&word);
            if !tokens.is_empty() {
                terms.push(Term::Text(tokens));
            }
        }
    }
    Query { terms }
}

fn operator_term(word: &str, utc_offset_minutes: i32) -> Option<Term> {
    let (key, value) = word.split_once(':')?;
    let field = |f: Field| {
        let tokens = tokenize(value);
        (!tokens.is_empty()).then_some(Term::In(f, tokens))
    };
    match key.to_ascii_lowercase().as_str() {
        "from" => field(Field::From),
        "to" => field(Field::To),
        "cc" => field(Field::Cc),
        "subject" => field(Field::Subject),
        "body" => field(Field::Body),
        "filename" => field(Field::Attachment),
        "has" if value.eq_ignore_ascii_case("attachment") => Some(Term::HasAttachment),
        "is" if value.eq_ignore_ascii_case("unread") => Some(Term::Unread),
        "is" if value.eq_ignore_ascii_case("read") => Some(Term::Read),
        "after" => local_midnight(value, utc_offset_minutes).map(Term::After),
        "before" => local_midnight(value, utc_offset_minutes).map(Term::Before),
        _ => None,
    }
}

/// Splits on whitespace, keeping `"quoted text"` (also after `key:`) as one word.
fn split_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in input.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// `YYYY-MM-DD` (or `YYYY/MM/DD`) at local midnight, as a UTC instant.
fn local_midnight(date: &str, utc_offset_minutes: i32) -> Option<UtcTimestamp> {
    let mut parts = date.split(['-', '/']);
    let y: i64 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let civil = CivilDateTime { year: y, month: m, day: d, hour: 0, minute: 0, second: 0 };
    UtcTimestamp::from_civil(civil, utc_offset_minutes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn spec_query_parses_into_every_operator() {
        let q = parse_query(
            r#"subject:"bao cao" from:ketoan@company.example has:attachment is:unread after:2026-11-01 before:2026-12-01"#,
            0,
        );
        assert_eq!(
            q.terms,
            vec![
                Term::In(Field::Subject, vec!["bao".into(), "cao".into()]),
                Term::In(Field::From, vec!["ketoan".into(), "company".into(), "example".into()]),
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
    fn malformed_operators_become_text() {
        assert_eq!(
            parse_query("after:2026-02-30", 0).terms,
            vec![Term::Text(vec!["after".into(), "2026".into(), "02".into(), "30".into()])]
        );
        assert_eq!(parse_query("has:nothing", 0).terms, vec![Term::Text(vec!["has".into(), "nothing".into()])]);
        assert!(parse_query("   ", 0).terms.is_empty());
    }

    #[test]
    fn free_text_is_normalised() {
        assert_eq!(parse_query("Hợp Đ", 0).terms, vec![Term::Text(vec!["hop".into()]), Term::Text(vec!["d".into()])]);
    }

    proptest! {
        #[test]
        fn parser_never_panics(s in any::<String>(), off in -900i32..900) {
            let _ = parse_query(&s, off);
        }
    }
}
