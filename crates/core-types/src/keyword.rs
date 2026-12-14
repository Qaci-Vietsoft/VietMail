//! Message keywords (flags) and the shared-mailbox workflow keyword convention.
//!
//! JMAP (RFC 8621 §4.1.1) and IMAP (RFC 9051 `flag-keyword` = `atom`) only allow printable ASCII
//! without a few specials. Unicode labels must never be smuggled in here (folders-labels-rules
//! spec); [`Keyword`] makes that impossible by construction.

use serde::{Deserialize, Serialize};

use crate::{ErrorCode, InputField};

/// Longest keyword JMAP allows.
const MAX_KEYWORD_LEN: usize = 255;
/// Characters RFC 8621 / RFC 9051 exclude from keywords.
const FORBIDDEN: &[u8] = b"(){]%*\"\\";

/// A validated, lowercased ASCII keyword such as `$seen` or `vm-status-open`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Keyword(String);

impl Keyword {
    /// `$seen`
    pub const SEEN: &'static str = "$seen";
    /// `$flagged`
    pub const FLAGGED: &'static str = "$flagged";
    /// Server importance, independent of the user's star.
    pub const IMPORTANT: &'static str = "$important";
    /// `$answered`
    pub const ANSWERED: &'static str = "$answered";
    /// `$forwarded`
    pub const FORWARDED: &'static str = "$forwarded";
    /// `$draft`
    pub const DRAFT: &'static str = "$draft";
    /// `vm-pinned`: the user pinned the message to the top of its list.
    pub const PINNED: &'static str = "vm-pinned";
    /// Snoozed: hidden from `Inbox` until its wake time (the schedule is a local setting).
    pub const SNOOZED: &'static str = "vm-snoozed";
    /// A read receipt was sent or declined (RFC 3503): no device asks again.
    pub const MDN_SENT: &'static str = "$mdnsent";
    /// `$junk`: the user (or the server's filter) judged the message spam or phishing.
    pub const JUNK: &'static str = "$junk";
    /// `$notjunk`: the user judged the message legitimate.
    pub const NOTJUNK: &'static str = "$notjunk";

    /// Validates and lowercases `raw`.
    ///
    /// # Errors
    /// [`ErrorCode::InvalidInput`] (`keyword`) when empty, too long, non-ASCII or containing a
    /// forbidden character.
    pub fn new(raw: &str) -> Result<Self, ErrorCode> {
        let valid = !raw.is_empty()
            && raw.len() <= MAX_KEYWORD_LEN
            && raw.bytes().all(|b| (0x21..=0x7e).contains(&b) && !FORBIDDEN.contains(&b));
        if valid {
            Ok(Self(raw.to_ascii_lowercase()))
        } else {
            Err(ErrorCode::InvalidInput { field: InputField::Keyword })
        }
    }

    /// The keyword text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Keyword {
    type Error = ErrorCode;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<Keyword> for String {
    fn from(k: Keyword) -> Self {
        k.0
    }
}

impl std::fmt::Display for Keyword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The shared-mailbox workflow convention (resolved decision OQ2), configurable per deployment.
///
/// Defaults: mutually exclusive `vm-status-open` / `vm-status-pending` / `vm-status-done` (no
/// status keyword = new) and at most one `vm-assignee-<principalId>`. No `$` prefix, to stay out
/// of the IANA keyword namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusWorkflowConfig {
    pub status_prefix: String,
    pub statuses: Vec<String>,
    pub assignee_prefix: String,
}

impl Default for StatusWorkflowConfig {
    fn default() -> Self {
        Self {
            status_prefix: "vm-status-".into(),
            statuses: vec!["open".into(), "pending".into(), "done".into()],
            assignee_prefix: "vm-assignee-".into(),
        }
    }
}

impl StatusWorkflowConfig {
    /// The keyword for a configured status name.
    ///
    /// # Errors
    /// [`ErrorCode::InvalidInput`] when `status` is not configured or forms an invalid keyword.
    pub fn status_keyword(&self, status: &str) -> Result<Keyword, ErrorCode> {
        if !self.statuses.iter().any(|s| s.eq_ignore_ascii_case(status)) {
            return Err(ErrorCode::InvalidInput { field: InputField::Keyword });
        }
        Keyword::new(&format!("{}{status}", self.status_prefix))
    }

    /// Every configured status keyword (all of them are cleared when one is set).
    ///
    /// # Errors
    /// [`ErrorCode::InvalidInput`] when the configuration forms an invalid keyword.
    pub fn all_status_keywords(&self) -> Result<Vec<Keyword>, ErrorCode> {
        self.statuses.iter().map(|s| Keyword::new(&format!("{}{s}", self.status_prefix))).collect()
    }

    /// The assignee keyword for a server principal id (ASCII; never an e-mail or display name).
    ///
    /// # Errors
    /// [`ErrorCode::InvalidInput`] when the principal id would make an invalid keyword.
    pub fn assignee_keyword(&self, principal_id: &str) -> Result<Keyword, ErrorCode> {
        if principal_id.is_empty() {
            return Err(ErrorCode::InvalidInput { field: InputField::Keyword });
        }
        Keyword::new(&format!("{}{principal_id}", self.assignee_prefix))
    }

    /// Whether `k` is one of the configured status keywords.
    #[must_use]
    pub fn is_status(&self, k: &Keyword) -> bool {
        k.as_str()
            .strip_prefix(self.status_prefix.as_str())
            .is_some_and(|rest| self.statuses.iter().any(|s| s.eq_ignore_ascii_case(rest)))
    }

    /// Whether `k` is an assignee keyword.
    #[must_use]
    pub fn is_assignee(&self, k: &Keyword) -> bool {
        k.as_str().strip_prefix(self.assignee_prefix.as_str()).is_some_and(|rest| !rest.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_and_specials_are_rejected() {
        for bad in ["Quan trọng", "has space", "", "a(b", "x*", "q\"", "back\\slash", "br]", "\u{7f}"] {
            assert!(Keyword::new(bad).is_err(), "{bad:?} must be rejected");
        }
        assert!(Keyword::new(&"a".repeat(256)).is_err());
    }

    #[test]
    fn valid_keywords_are_lowercased() {
        assert_eq!(Keyword::new("$Forwarded").unwrap().as_str(), "$forwarded");
        assert_eq!(Keyword::new("vm-label-quan-trong").unwrap().as_str(), "vm-label-quan-trong");
    }

    #[test]
    fn deserialising_validates() {
        assert!(serde_json::from_str::<Keyword>("\"Tài chính\"").is_err());
        assert_eq!(serde_json::from_str::<Keyword>("\"$SEEN\"").unwrap().as_str(), Keyword::SEEN);
    }

    #[test]
    fn default_workflow_matches_oq2() {
        let c = StatusWorkflowConfig::default();
        let names: Vec<String> = c.all_status_keywords().unwrap().into_iter().map(String::from).collect();
        assert_eq!(names, ["vm-status-open", "vm-status-pending", "vm-status-done"]);
        let alice = c.assignee_keyword("alice").unwrap();
        assert_eq!(alice.as_str(), "vm-assignee-alice");
        assert!(c.is_assignee(&alice));
        assert!(c.is_status(&c.status_keyword("open").unwrap()));
        assert!(!c.is_status(&alice));
        assert!(c.status_keyword("archived").is_err());
        assert!(c.assignee_keyword("bob smith").is_err());
        assert!(c.assignee_keyword("").is_err());
    }
}
