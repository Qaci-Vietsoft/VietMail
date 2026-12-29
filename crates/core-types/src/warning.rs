//! Structured security warnings attached to a message (spam-phishing-defense spec).
//!
//! These are data, not text: the frontend chooses wording and presentation. Every variant here
//! is high severity: it must be shown before the user acts on the message.

use serde::{Deserialize, Serialize};

/// A failed sender-authentication verdict from the account's own receiving server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "warning", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuthWarning {
    /// The trusted `Authentication-Results` header reports `dmarc=fail`.
    DmarcFail,
    /// No DMARC verdict, and SPF failed.
    SpfFail,
}

/// A phishing indicator found in the sender, display name or links of a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "warning", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PhishingWarning {
    /// The sender is outside the account's organisation domains (and their subdomains).
    ExternalSender {
        /// The sender's domain, in ASCII (Punycode) form, e.g. `gmail.com`.
        sender_domain: String,
    },
    /// The sender's domain looks like a known domain (TR39 skeleton) without being it.
    HomographDomain {
        /// The real domain, in ASCII (Punycode) form, e.g. `xn--pypal-4ve.com`.
        actual_ascii: String,
        /// The known domain it imitates, e.g. `paypal.com`.
        resembles: String,
    },
    /// The display name carries an address that is not the real sender address.
    DisplayNameAddressMismatch {
        /// The address written in the display name.
        shown: String,
        /// The address the message really comes from.
        actual: String,
    },
    /// The display name is one the user knows from another address (a person written to, or a
    /// company whose mail now seems to come from a public mailbox).
    KnownNameOtherAddress {
        /// The display name, as written.
        name: String,
        /// The address that name is known from.
        known: String,
        /// The address the message really comes from.
        actual: String,
    },
    /// A link's visible text names one domain while its `href` goes to another.
    LinkDomainMismatch {
        /// The domain the reader sees.
        shown_domain: String,
        /// The domain the link really opens (ASCII form).
        actual_domain: String,
    },
}

/// Where an automatic forwarding to an outside address was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardingSource {
    /// A filter rule saved in VietMail (`Forward` action).
    LocalRule,
    /// A `redirect` in a Sieve script on the server that VietMail did not write (e.g. added by
    /// someone signed in to the webmail).
    ServerSieve,
}

/// Mail of the account is forwarded automatically outside its organisation domains, and the
/// user has not confirmed it yet. High severity: shown until confirmed or disabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardingAlert {
    /// Lowercase.
    pub target_address: String,
    pub source: ForwardingSource,
    pub detected_at: crate::UtcTimestamp,
}
