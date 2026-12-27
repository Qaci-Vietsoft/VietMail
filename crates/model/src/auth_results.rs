//! Tamper-resistant `Authentication-Results` (RFC 8601) reading (spam-phishing-defense spec).
//!
//! Anyone can write an `Authentication-Results` header into a message before sending it. Only
//! the account's own receiving server is trusted, and it prepends its header, so only the
//! **topmost** header is read, and only when its `authserv-id` is the account's. Headers below
//! it are ignored entirely, whatever they claim.

use vietmail_core_types::AuthWarning;

/// A method result (RFC 8601 §2.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthResult {
    Pass,
    Fail,
    SoftFail,
    Neutral,
    None,
    TempError,
    PermError,
    Policy,
    Other,
}

impl AuthResult {
    fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "pass" => Self::Pass,
            "fail" | "hardfail" => Self::Fail,
            "softfail" => Self::SoftFail,
            "neutral" => Self::Neutral,
            "none" => Self::None,
            "temperror" => Self::TempError,
            "permerror" => Self::PermError,
            "policy" => Self::Policy,
            _ => Self::Other,
        }
    }
}

/// The trusted verdicts and the warnings they raise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthSummary {
    /// The topmost header came from the account's own server.
    pub trusted: bool,
    pub dmarc: Option<AuthResult>,
    pub spf: Option<AuthResult>,
    pub dkim: Vec<AuthResult>,
    pub warnings: Vec<AuthWarning>,
}

/// Reads `headers` (the `Authentication-Results` values, top of the message first) for an
/// account whose receiving server stamps `authserv_id`.
///
/// Raises [`AuthWarning::DmarcFail`] on `dmarc=fail`, or [`AuthWarning::SpfFail`] on `spf=fail`
/// when there is no DMARC verdict.
#[must_use]
pub fn evaluate_authentication_results(headers: &[&str], authserv_id: &str) -> AuthSummary {
    let Some(top) = headers.first() else { return AuthSummary::default() };
    let cleaned = strip_comments(top);
    let mut sections = split_sections(&cleaned).into_iter();
    let id = sections.next().and_then(|s| s.split_whitespace().next().map(str::to_owned)).unwrap_or_default();
    if id.is_empty() || !id.eq_ignore_ascii_case(authserv_id.trim()) {
        return AuthSummary::default();
    }
    let mut summary = AuthSummary { trusted: true, ..AuthSummary::default() };
    for section in sections {
        let Some((method, result)) = section.split_whitespace().next().and_then(|t| t.split_once('=')) else {
            continue;
        };
        let method = method.split('/').next().unwrap_or_default().to_ascii_lowercase();
        let result = AuthResult::parse(result);
        match method.as_str() {
            "dmarc" => summary.dmarc = Some(result),
            "spf" => summary.spf = Some(result),
            "dkim" => summary.dkim.push(result),
            _ => {}
        }
    }
    match (summary.dmarc, summary.spf) {
        (Some(AuthResult::Fail), _) => summary.warnings.push(AuthWarning::DmarcFail),
        (None | Some(AuthResult::None), Some(AuthResult::Fail)) => summary.warnings.push(AuthWarning::SpfFail),
        _ => {}
    }
    summary
}

/// Whether the account's own receiving server vouches that the message really comes from
/// `sender_domain`: its topmost header (see [`evaluate_authentication_results`]) has
/// `dmarc=pass` for a `header.from` that is the sender's domain or a parent of it, or, when it
/// gave no DMARC verdict at all, `dkim=pass` for such a `header.d` (or the domain of `header.i`).
/// A DMARC verdict other than `pass` is never overruled by a signature. Comments and quoted
/// strings cannot add a verdict. (Policy after MailCraft's `vouched`, written for VietMail.)
#[must_use]
pub fn sender_vouched(headers: &[&str], authserv_id: &str, sender_domain: &str) -> bool {
    let sender_domain = sender_domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if sender_domain.is_empty() || !sender_domain.is_ascii() {
        return false;
    }
    let Some(top) = headers.first() else { return false };
    let cleaned = strip_comments(top);
    let mut sections = split_sections(&cleaned).into_iter();
    let id = sections.next().and_then(|s| s.split_whitespace().next().map(str::to_owned)).unwrap_or_default();
    if id.is_empty() || !id.eq_ignore_ascii_case(authserv_id.trim()) {
        return false;
    }
    let clauses: Vec<Vec<&str>> = sections.map(split_words).collect();
    let verdict = |words: &[&str]| {
        let (method, result) = words.first()?.split_once('=')?;
        Some((method.split('/').next().unwrap_or_default().to_ascii_lowercase(), AuthResult::parse(result)))
    };
    let property = |words: &[&str], key: &str| {
        words.iter().skip(1).find_map(|w| w.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.trim_matches('"').to_owned()))
    };
    let stands_for = |judged: &str| {
        let judged = judged.trim_end_matches('.').to_ascii_lowercase();
        judged == sender_domain
            || (judged.contains('.') && sender_domain.strip_suffix(judged.as_str()).is_some_and(|head| head.ends_with('.')))
    };
    let dmarc_given = clauses.iter().any(|w| verdict(w).is_some_and(|(m, _)| m == "dmarc"));
    clauses.iter().any(|words| match verdict(words) {
        Some((m, AuthResult::Pass)) if m == "dmarc" => property(words, "header.from").is_some_and(|d| stands_for(&d)),
        Some((m, AuthResult::Pass)) if m == "dkim" && !dmarc_given => property(words, "header.d")
            .or_else(|| property(words, "header.i").and_then(|i| i.rsplit_once('@').map(|(_, d)| d.to_owned())))
            .is_some_and(|d| stands_for(&d)),
        _ => false,
    })
}

/// Removes RFC 5322 comments `( ... )`, nested, outside quoted strings.
fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let (mut depth, mut quoted, mut escaped) = (0u32, false, false);
    for c in s.chars() {
        if escaped {
            escaped = false;
            if depth == 0 {
                out.push(c);
            }
            continue;
        }
        match c {
            '\\' => {
                escaped = true;
                if depth == 0 {
                    out.push(c);
                }
            }
            '"' if depth == 0 => {
                quoted = !quoted;
                out.push(c);
            }
            '(' if !quoted => depth = depth.saturating_add(1),
            ')' if !quoted && depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// Splits on `;` outside quoted strings.
fn split_sections(s: &str) -> Vec<&str> {
    split_unquoted(s, |c| c == ';')
}

/// Splits on whitespace outside quoted strings, so that nothing said inside one becomes a word.
fn split_words(s: &str) -> Vec<&str> {
    split_unquoted(s, char::is_whitespace).into_iter().filter(|w| !w.is_empty()).collect()
}

/// Splits where `separates` says so, outside quoted strings. A `\"` does not open or close one,
/// as in [`strip_comments`].
fn split_unquoted(s: &str, separates: impl Fn(char) -> bool) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            _ if !quoted && separates(c) => {
                out.push(s.get(start..i).unwrap_or_default().trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(s.get(start..).unwrap_or_default().trim());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const OURS: &str = "mx.vietmail.example";

    #[test]
    fn forged_lower_header_is_ignored_and_dmarc_fail_warns() {
        let headers = [
            "mx.vietmail.example; spf=pass smtp.mailfrom=bank.example; dkim=fail header.d=bank.example; \
             dmarc=fail (p=reject) header.from=bank.example",
            "fake.mx; dmarc=pass header.from=bank.example; spf=pass",
        ];
        let s = evaluate_authentication_results(&headers, OURS);
        assert!(s.trusted);
        assert_eq!(s.dmarc, Some(AuthResult::Fail));
        assert_eq!(s.warnings, vec![AuthWarning::DmarcFail]);
    }

    #[test]
    fn a_forged_header_on_top_is_not_trusted() {
        let headers = ["fake.mx; dmarc=pass; spf=pass", "mx.vietmail.example; dmarc=fail"];
        let s = evaluate_authentication_results(&headers, OURS);
        assert!(!s.trusted);
        assert_eq!(s.dmarc, None);
        assert!(s.warnings.is_empty());
    }

    #[test]
    fn spf_fail_warns_only_without_dmarc() {
        let s = evaluate_authentication_results(&["MX.VietMail.Example 1; spf=fail smtp.mailfrom=x.example"], OURS);
        assert_eq!(s.warnings, vec![AuthWarning::SpfFail]);
        let s = evaluate_authentication_results(&["mx.vietmail.example; spf=fail; dmarc=none"], OURS);
        assert_eq!(s.warnings, vec![AuthWarning::SpfFail]);
        let s = evaluate_authentication_results(&["mx.vietmail.example; spf=fail; dmarc=pass"], OURS);
        assert!(s.warnings.is_empty());
    }

    #[test]
    fn comments_and_quotes_cannot_inject_results() {
        let s = evaluate_authentication_results(
            &["mx.vietmail.example (dmarc=pass; spf=pass); dmarc=fail reason=\"x; dmarc=pass\""],
            OURS,
        );
        assert_eq!(s.dmarc, Some(AuthResult::Fail));
        assert_eq!(s.warnings, vec![AuthWarning::DmarcFail]);
        assert!(!evaluate_authentication_results(&[], OURS).trusted);
        assert!(!evaluate_authentication_results(&["mx.vietmail.example.evil; dmarc=pass"], OURS).trusted);
    }

    #[test]
    fn vouched_needs_the_own_servers_pass_for_the_senders_domain() {
        let v = |h: &str, d: &str| sender_vouched(&[h], OURS, d);
        assert!(v("mx.vietmail.example; dmarc=pass header.from=shop.example", "shop.example"));
        assert!(v("mx.vietmail.example; dmarc=pass header.from=shop.example", "news.shop.example"), "parent domain");
        assert!(!v("mx.vietmail.example; dmarc=pass header.from=shop.example", "evilshop.example"));
        assert!(!v("mx.vietmail.example; dmarc=pass header.from=example", "shop.example"), "a bare label stands for nobody");
        assert!(!v("mx.vietmail.example; dmarc=fail header.from=shop.example; dkim=pass header.d=shop.example", "shop.example"));
        assert!(v("mx.vietmail.example; spf=pass; dkim=pass header.i=@shop.example", "shop.example"), "DKIM without DMARC");
        assert!(!v("mx.vietmail.example; dkim=pass header.d=other.example", "shop.example"));
        assert!(!v("mx.vietmail.example; spf=pass smtp.mailfrom=shop.example", "shop.example"), "SPF alone is not enough");
        assert!(!v("mx.vietmail.example (dmarc=pass header.from=shop.example); spf=pass", "shop.example"), "comment");
        assert!(!v("fake.mx; dmarc=pass header.from=shop.example", "shop.example"), "not our server");
        assert!(!sender_vouched(&["fake.mx; dmarc=pass header.from=a.example", "mx.vietmail.example; dmarc=pass header.from=a.example"], OURS, "a.example"));
        assert!(!sender_vouched(&[], OURS, "a.example"));
    }

    #[test]
    fn quoted_values_cannot_name_another_signer() {
        let v = |h: &str| sender_vouched(&[h], OURS, "shop.example");
        assert!(!v(r#"mx.vietmail.example; dkim=pass header.i="x header.d=shop.example y"@evil.example"#));
        assert!(!v(r#"mx.vietmail.example; dkim=pass header.i="x@shop.example"@evil.example"#));
        // A quote escaped inside a quoted string does not end it.
        assert!(!v(r#"mx.vietmail.example; spf=pass reason="a\"; dmarc=pass header.from=shop.example""#));
        // What the server itself says after a quoted value still counts.
        assert!(v(r#"mx.vietmail.example; dkim=pass reason="good signature" header.d=shop.example"#));
        assert!(v(r#"mx.vietmail.example; dkim=pass header.i="news team"@shop.example"#));
    }

    proptest! {
        #[test]
        fn never_panics(h in any::<String>(), id in "[a-z.]{1,20}") {
            let _ = sender_vouched(&[&h], &id, "a.example");
            let _ = evaluate_authentication_results(&[&h], &id);
        }
    }
}
