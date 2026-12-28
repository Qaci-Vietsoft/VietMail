//! What an account's server can do, discovered at connect time.
//!
//! Frontends switch features on and off from this table, never from the provider's name.

use serde::{Deserialize, Serialize};

/// Capability table of one account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCapabilities {
    /// Server-side Sieve (JMAP Sieve RFC 9661 or ManageSieve RFC 5804).
    pub sieve: bool,
    /// Server-held scheduled send (JMAP delayed submission or SMTP FUTURERELEASE), if any.
    pub delayed_send: Option<DelayedSendCapability>,
    /// Shared mailboxes (JMAP Sharing or IMAP ACL RFC 4314).
    pub sharing: bool,
    /// How user labels are represented on this server.
    pub label_model: LabelModel,
    /// The server supplies conversation ids (JMAP `threadId`, Gmail `X-GM-THRID`).
    pub server_threading: bool,
    /// How the server pushes changes.
    pub push_mode: PushMode,
    /// Largest file, in bytes, the account's storage accepts as a cloud link (none: attachments
    /// travel inside the message only).
    #[serde(default)]
    pub cloud_upload_limit: Option<u64>,
    /// Largest message, in bytes as sent (files base64-encoded), the server announces it takes.
    #[serde(default)]
    pub max_message_size: Option<u64>,
    /// Server-side automatic replies: Sieve with the `vacation` extension.
    #[serde(default)]
    pub vacation_sieve: bool,
}

impl Default for AccountCapabilities {
    /// The most conservative table: plain IMAP without extensions.
    fn default() -> Self {
        Self {
            sieve: false,
            delayed_send: None,
            sharing: false,
            label_model: LabelModel::ImapKeywords,
            server_threading: false,
            push_mode: PushMode::None,
            cloud_upload_limit: None,
            max_message_size: None,
            vacation_sieve: false,
        }
    }
}

/// Limits of server-side scheduled send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelayedSendCapability {
    /// Longest delay the server accepts, in seconds (`maxDelayedSend` / FUTURERELEASE max).
    pub max_seconds: u64,
}

/// Representation of user labels (Unicode display names) on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelModel {
    /// A label is a JMAP Mailbox; a message belongs to several `mailboxIds` (Stalwart).
    JmapMultiMailbox,
    /// Gmail `X-GM-LABELS`.
    GmailLabels,
    /// ASCII keyword `vm-label-<slug>` plus a local display-name table (plain IMAP).
    ImapKeywords,
}

/// Push channel for realtime updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushMode {
    /// Polling only.
    None,
    /// IMAP IDLE (RFC 2177).
    ImapIdle,
    /// JMAP EventSource (RFC 8620 §7.3).
    JmapEventSource,
    /// JMAP over WebSocket (RFC 8887).
    JmapWebSocket,
}
