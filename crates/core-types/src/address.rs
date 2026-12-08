//! E-mail addresses.

use serde::{Deserialize, Serialize};

/// A mailbox address with an optional display name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EmailAddress {
    /// Display name, as decoded from the header (may be empty or hostile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `local@domain`.
    pub addr: String,
}

impl EmailAddress {
    /// An address without a display name.
    #[must_use]
    pub fn new(addr: impl Into<String>) -> Self {
        Self { name: None, addr: addr.into() }
    }

    /// An address with a display name.
    #[must_use]
    pub fn with_name(name: impl Into<String>, addr: impl Into<String>) -> Self {
        Self { name: Some(name.into()), addr: addr.into() }
    }

    /// The comparison key: trimmed and ASCII-lowercased. Domains are case-insensitive; local
    /// parts practically are on every server VietMail targets.
    #[must_use]
    pub fn key(&self) -> String {
        self.addr.trim().to_ascii_lowercase()
    }

    /// Whether two addresses denote the same mailbox (display names ignored).
    #[must_use]
    pub fn same_mailbox(&self, other: &Self) -> bool {
        self.key() == other.key()
    }

    /// The domain part, lowercased, if the address has one.
    #[must_use]
    pub fn domain(&self) -> Option<String> {
        self.addr.rsplit_once('@').map(|(_, d)| d.trim().to_ascii_lowercase()).filter(|d| !d.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_ignores_case_whitespace_and_display_name() {
        let a = EmailAddress::with_name("Me", " Me@Company.Example ");
        let b = EmailAddress::new("me@company.example");
        assert!(a.same_mailbox(&b));
        assert_eq!(a.domain().as_deref(), Some("company.example"));
        assert_eq!(EmailAddress::new("no-domain").domain(), None);
    }
}
