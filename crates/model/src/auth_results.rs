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
    let mut out = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                out.push(s.get(start..i).unwrap_or_default().trim());
                start = i + 1;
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

    proptest! {
        #[test]
        fn never_panics(h in any::<String>(), id in "[a-z.]{1,20}") {
            let _ = evaluate_authentication_results(&[&h], &id);
        }
    }
}
