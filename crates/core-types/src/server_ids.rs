//! Server-side identifiers, mapped onto stable internal IDs by the store.

use serde::{Deserialize, Serialize};

use crate::MailboxId;

/// A JMAP `Email` id (RFC 8620 `Id`, opaque to the client).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JmapEmailId(pub String);

/// Gmail's `X-GM-MSGID`: one id per message across every label it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GmailMsgId(pub u64);

/// Where a message lives on its server.
///
/// IMAP UIDs only mean something inside one mailbox and one `UIDVALIDITY` epoch, so the local
/// mailbox is part of the key; when `UIDVALIDITY` changes every `Imap` entry of that mailbox is
/// dropped and rebuilt.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerMessageRef {
    /// A JMAP account's email id.
    Jmap { id: JmapEmailId },
    /// An IMAP message in one mailbox epoch.
    Imap { mailbox: MailboxId, uidvalidity: u32, uid: u32 },
    /// A Gmail message (deduplicated across labels).
    Gmail { msgid: GmailMsgId },
}

/// Where a mailbox lives on its server.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerMailboxRef {
    /// A JMAP `Mailbox` id.
    Jmap { id: String },
    /// An IMAP mailbox name (modified UTF-7 already decoded) and its hierarchy delimiter.
    Imap { name: String, delimiter: Option<char> },
}
