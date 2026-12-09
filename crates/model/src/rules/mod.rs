//! The unified `RuleAst` (folders-labels-rules spec, design §6).
//!
//! One rule definition runs in two places:
//! - Sieve-capable accounts (Stalwart): [`compile_sieve`] produces a separate script,
//!   [`RULES_SCRIPT_NAME`], that the active script pulls in with [`with_rules_include`]
//!   (RFC 6609), so an existing vacation script is never overwritten. Mailboxes are addressed
//!   with `:mailboxid` (RFC 9042) and survive renames.
//! - Other accounts: [`run_client_rules`] evaluates new `Inbox` messages past the high-water
//!   mark, within [`RULE_BUDGET`] per message, producing idempotent pending operations only.

mod client;
mod sieve;

use serde::{Deserialize, Serialize};
use vietmail_core_types::{EmailAddress, Keyword, MailboxId, RuleId, UtcTimestamp};

pub use client::{ClientMessage, ClientRunOutcome, RULE_BUDGET, run_client_rules};
mod redirects;
mod vacation;

pub use redirects::{disable_redirect, sieve_redirects};
pub use vacation::{AutoReply, VACATION_SCRIPT_NAME, compile_vacation};
pub use sieve::{RULES_SCRIPT_NAME, SieveMailbox, compile_sieve, with_include, with_rules_include};

/// A filter rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: RuleId,
    pub name: String,
    pub enabled: bool,
    /// Messages received before this never trigger the rule on the client.
    pub created_at: UtcTimestamp,
    pub match_mode: MatchMode,
    /// An empty list matches every message.
    pub conditions: Vec<Condition>,
    pub actions: Vec<Action>,
}

/// How conditions combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    /// Every condition (Sieve `allof`).
    All,
    /// At least one condition (Sieve `anyof`).
    Any,
}

/// A test on one header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    pub field: RuleField,
    pub op: TextOp,
    pub value: String,
}

/// The header a condition reads. Address fields compare the address only, never the display
/// name (which the sender controls freely).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleField {
    From,
    To,
    Cc,
    Subject,
}

/// Case-insensitive comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextOp {
    Contains,
    Is,
}

/// What a matching rule does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    /// Move out of `Inbox` into a folder.
    MoveTo {
        mailbox: MailboxId,
    },
    /// Add a label, keeping the message where it is.
    AddLabel {
        label: LabelTarget,
    },
    MarkRead,
    Flag,
    /// Server-side only: forbidden on the client, where two devices would both send it.
    Forward {
        to: EmailAddress,
    },
}

/// How a label is stored, per the account's label model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LabelTarget {
    /// JMAP multi-mailbox and Gmail labels.
    Mailbox { mailbox: MailboxId },
    /// Plain IMAP: an ASCII keyword such as `vm-label-tai-chinh`.
    Keyword { keyword: Keyword },
}

#[cfg(test)]
mod tests;
