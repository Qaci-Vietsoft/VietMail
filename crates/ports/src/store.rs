//! The offline mail store port and the records it keeps (email-messaging › Offline Storage).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use crate::MailboxRights;
use vietmail_core_types::{
    AccountId, AccountRecord, DraftId, EmailAddress, ErrorCode, Keyword, MailboxId, MailboxRole, MessageId,
    OutboxItemId, OutboxRemoval, OutboxState, PendingOpId, ServerMailboxRef, ServerMessageRef, ThreadId, UtcTimestamp,
};

/// Content up to this many bytes is kept inline in the log; larger content becomes a
/// write-once SHA-256 blob (spec: blobs for > 1 KiB).
pub const INLINE_BLOB_MAX: usize = 1024;

/// A SHA-256 digest naming a content-addressed blob. Serialised as 64 lowercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlobHash(pub [u8; 32]);

impl BlobHash {
    /// Lowercase hex form (also the blob's file name).
    #[must_use]
    pub fn to_hex(&self) -> String {
        use std::fmt::Write;
        let mut s = String::with_capacity(64);
        for b in self.0 {
            // Writing to a String cannot fail.
            let _ = write!(s, "{b:02x}");
        }
        s
    }

    /// Parses 64 hex digits (either case).
    #[must_use]
    pub fn from_hex(s: &str) -> Option<Self> {
        let (pairs, rest) = s.as_bytes().as_chunks::<2>();
        if pairs.len() != 32 || !rest.is_empty() {
            return None;
        }
        let mut out = [0u8; 32];
        for (slot, [hi, lo]) in out.iter_mut().zip(pairs) {
            *slot = (hex_val(*hi)? << 4) | hex_val(*lo)?;
        }
        Some(Self(out))
    }
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl Serialize for BlobHash {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for BlobHash {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::from_hex(&s).ok_or_else(|| serde::de::Error::custom("invalid blob hash"))
    }
}

/// Where a piece of content is kept.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlobRef {
    /// Small content stored in the log record itself.
    Inline { bytes: Vec<u8> },
    /// Content stored once under its SHA-256.
    Sha256 { hash: BlobHash, size: u64 },
}

/// A mailbox (folder, or label-mailbox on JMAP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxRecord {
    pub id: MailboxId,
    pub name: String,
    #[serde(default)]
    pub parent: Option<MailboxId>,
    #[serde(default)]
    pub role: Option<MailboxRole>,
    #[serde(default)]
    pub server: Option<ServerMailboxRef>,
    /// What the user may do here; `None`: the user's own mailbox (every right).
    #[serde(default)]
    pub rights: Option<MailboxRights>,
}

impl MailboxRecord {
    /// The effective rights (owner rights when the server reported none).
    #[must_use]
    pub fn effective_rights(&self) -> MailboxRights {
        self.rights.unwrap_or(MailboxRights::OWNER)
    }
}

/// A message's metadata. The body is loaded lazily from [`MessageRecord::body`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: MessageId,
    pub mailboxes: BTreeSet<MailboxId>,
    #[serde(default)]
    pub keywords: BTreeSet<Keyword>,
    #[serde(default)]
    pub thread: Option<ThreadId>,
    /// JMAP `threadId` / Gmail `X-GM-THRID`, when the server provides one.
    #[serde(default)]
    pub server_thread_id: Option<String>,
    pub received_at: UtcTimestamp,
    #[serde(default)]
    pub sent_at: Option<UtcTimestamp>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub from: Vec<EmailAddress>,
    #[serde(default)]
    pub to: Vec<EmailAddress>,
    #[serde(default)]
    pub cc: Vec<EmailAddress>,
    /// The RFC 5322 `Message-ID`, without angle brackets.
    #[serde(default)]
    pub rfc_message_id: Option<String>,
    #[serde(default)]
    pub in_reply_to: Vec<String>,
    #[serde(default)]
    pub references: Vec<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub has_attachment: bool,
    /// S/MIME or OpenPGP encrypted: only the ciphertext is ever stored (decrypted plaintext
    /// lives in RAM while viewed, never on disk nor in the search index).
    #[serde(default)]
    pub encrypted: bool,
    /// Mass mail (mailing list, bulk or automatic sender), for the Focused / Other split.
    #[serde(default)]
    pub bulk: bool,
    /// The raw RFC 5322 message; `None` when only metadata is kept (outside the sync window).
    #[serde(default)]
    pub body: Option<BlobRef>,
}

/// One idempotent offline operation awaiting upload (design §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOp {
    pub id: PendingOpId,
    pub created_at: UtcTimestamp,
    pub kind: PendingOpKind,
}

/// The operation itself. Deltas only: never "replace the whole keyword / mailbox set".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PendingOpKind {
    SetKeyword { message: MessageId, keyword: Keyword },
    UnsetKeyword { message: MessageId, keyword: Keyword },
    PatchMailboxes { message: MessageId, add: Vec<MailboxId>, remove: Vec<MailboxId> },
    DeleteMessage { message: MessageId },
    UpsertDraft { draft: DraftId, message: MessageId },
}

/// One message in the outbox state machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxItem {
    pub id: OutboxItemId,
    pub draft: DraftId,
    /// The exact RFC 5322 bytes to submit.
    pub mime: BlobRef,
    pub envelope_from: EmailAddress,
    pub recipients: Vec<EmailAddress>,
    pub state: OutboxState,
    /// `true` when the schedule is held by this client because the server cannot hold it.
    #[serde(default)]
    pub scheduled_locally: bool,
    pub created_at: UtcTimestamp,
    /// Server-held release time (JMAP delayed submission / SMTP FUTURERELEASE).
    #[serde(default)]
    pub hold_until: Option<UtcTimestamp>,
    /// JMAP `Identity` to send as (shared mailbox Send-As).
    #[serde(default)]
    pub identity_id: Option<String>,
}

/// What a sync cursor belongs to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum SyncScope {
    /// Account-wide state (JMAP `Email` / `Mailbox` state).
    Account,
    /// One mailbox (IMAP).
    Mailbox { id: MailboxId },
}

/// How far synchronisation got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SyncCursor {
    Jmap { state: String },
    Imap { uidvalidity: u32, uid_next: u32, highest_modseq: Option<u64> },
}

/// A slice of a listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub offset: usize,
    pub limit: usize,
}

/// What compaction achieved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactStats {
    pub log_bytes_before: u64,
    pub log_bytes_after: u64,
    pub blobs_removed: u64,
}

/// One change inside a transaction. A transaction is all-or-nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "m", rename_all = "snake_case")]
pub enum StoreMutation {
    UpsertMailbox {
        mailbox: MailboxRecord,
    },
    /// Removes the mailbox and its id from every message's mailbox set.
    RemoveMailbox {
        id: MailboxId,
    },
    /// Every referenced mailbox must exist.
    UpsertMessage {
        message: MessageRecord,
    },
    /// Removes the message and all of its server mappings.
    RemoveMessage {
        id: MessageId,
    },
    /// Points a server identifier at a local message (re-pointing it if it was elsewhere).
    MapServerId {
        message: MessageId,
        server: ServerMessageRef,
    },
    UnmapServerId {
        server: ServerMessageRef,
    },
    /// IMAP `UIDVALIDITY` changed: forget every UID mapping of that mailbox.
    ClearImapMapping {
        mailbox: MailboxId,
    },
    EnqueueOp {
        op: PendingOp,
    },
    /// Idempotent: completing an absent op is not an error.
    CompleteOp {
        id: PendingOpId,
    },
    /// A new item; it must start `Pending`.
    PutOutbox {
        item: OutboxItem,
    },
    /// Validated against [`OutboxState::check_transition`].
    SetOutboxState {
        id: OutboxItemId,
        state: OutboxState,
    },
    /// Validated against [`OutboxState::check_removal`].
    RemoveOutbox {
        id: OutboxItemId,
        reason: OutboxRemoval,
    },
    SetSyncCursor {
        scope: SyncScope,
        cursor: SyncCursor,
    },
    ClearSyncCursor {
        scope: SyncScope,
    },
    /// Stores an engine setting (signatures, drafts, rules, label names…) as JSON text. Blobs
    /// listed in `blobs` stay referenced (never garbage-collected) while the setting exists.
    PutSetting {
        key: String,
        value: String,
        #[serde(default)]
        blobs: Vec<BlobRef>,
    },
    /// Idempotent: removing an absent setting is not an error.
    RemoveSetting {
        key: String,
    },
}

/// The durable local store. All methods are synchronous; errors are [`ErrorCode`]s
/// (`not_found { entity: account }` for an account that was never registered).
pub trait MailStore: Send + Sync {
    /// Registers or updates an account (creating its isolated partition on first use).
    fn put_account(&self, record: AccountRecord) -> Result<(), ErrorCode>;
    /// Every registered account.
    fn accounts(&self) -> Result<Vec<AccountRecord>, ErrorCode>;
    /// Deletes the account's partition (log and blobs) and its registry entry.
    fn purge_account(&self, account: AccountId) -> Result<(), ErrorCode>;

    /// Applies `txn` atomically and durably: after `Ok`, it survives a crash; after `Err`,
    /// nothing of it is visible.
    fn apply(&self, account: AccountId, txn: Vec<StoreMutation>) -> Result<(), ErrorCode>;

    fn mailboxes(&self, account: AccountId) -> Result<Vec<MailboxRecord>, ErrorCode>;
    fn message(&self, account: AccountId, id: MessageId) -> Result<Option<MessageRecord>, ErrorCode>;
    /// Messages of a mailbox, newest first.
    fn messages_in_mailbox(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        page: Page,
    ) -> Result<Vec<MessageRecord>, ErrorCode>;
    fn resolve_server_ref(&self, account: AccountId, server: &ServerMessageRef)
    -> Result<Option<MessageId>, ErrorCode>;
    fn server_refs(&self, account: AccountId, message: MessageId) -> Result<Vec<ServerMessageRef>, ErrorCode>;

    /// Stores content (inline when ≤ [`INLINE_BLOB_MAX`], else as a deduplicated SHA-256 blob).
    fn put_blob(&self, account: AccountId, bytes: &[u8]) -> Result<BlobRef, ErrorCode>;
    /// Reads content back, verifying its hash (`storage_corrupted` on mismatch).
    fn read_blob(&self, account: AccountId, blob: &BlobRef) -> Result<Vec<u8>, ErrorCode>;

    /// Pending operations, oldest first.
    fn pending_ops(&self, account: AccountId) -> Result<Vec<PendingOp>, ErrorCode>;
    /// Outbox items, oldest first.
    fn outbox(&self, account: AccountId) -> Result<Vec<OutboxItem>, ErrorCode>;
    fn sync_cursor(&self, account: AccountId, scope: &SyncScope) -> Result<Option<SyncCursor>, ErrorCode>;
    /// One setting's JSON text.
    fn setting(&self, account: AccountId, key: &str) -> Result<Option<String>, ErrorCode>;
    /// Every setting whose key starts with `prefix`, sorted by key.
    fn settings(&self, account: AccountId, prefix: &str) -> Result<Vec<(String, String)>, ErrorCode>;

    /// Rewrites the account's log as one snapshot and removes unreferenced blobs.
    fn compact(&self, account: AccountId) -> Result<CompactStats, ErrorCode>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_hash_hex_round_trips_and_rejects_garbage() {
        let h = BlobHash([0xab; 32]);
        let hex = h.to_hex();
        assert_eq!(hex.len(), 64);
        assert_eq!(BlobHash::from_hex(&hex), Some(h));
        assert_eq!(BlobHash::from_hex(&hex.to_uppercase()), Some(h));
        assert_eq!(BlobHash::from_hex("zz"), None);
        assert_eq!(BlobHash::from_hex(&"g".repeat(64)), None);
        assert_eq!(BlobHash::from_hex("é".repeat(32).as_str()), None);
    }

    #[test]
    fn mutations_round_trip_through_json() {
        let m = StoreMutation::EnqueueOp {
            op: PendingOp {
                id: PendingOpId::new(),
                created_at: UtcTimestamp::from_millis(1),
                kind: PendingOpKind::SetKeyword { message: MessageId::new(), keyword: Keyword::new("$seen").unwrap() },
            },
        };
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<StoreMutation>(&json).unwrap(), m);
    }
}
