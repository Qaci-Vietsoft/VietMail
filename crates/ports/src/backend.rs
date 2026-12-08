//! The mail server port: one implementation per protocol family (JMAP; IMAP/SMTP), and later
//! Microsoft Graph behind the same trait (resolved decision OQ1).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vietmail_core_types::{
    AccountCapabilities, EmailAddress, ErrorCode, Keyword, MailboxRole, ServerMailboxRef, ServerMessageRef,
    UtcTimestamp,
};

use crate::{Page, SyncCursor, SyncScope};

/// What the signed-in principal may do in a mailbox (JMAP `myRights` / IMAP ACL RFC 4314).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxRights {
    pub may_read_items: bool,
    pub may_add_items: bool,
    pub may_remove_items: bool,
    pub may_set_keywords: bool,
    pub may_submit: bool,
}

impl MailboxRights {
    /// Full rights (one's own mailbox).
    pub const OWNER: Self = Self {
        may_read_items: true,
        may_add_items: true,
        may_remove_items: true,
        may_set_keywords: true,
        may_submit: true,
    };
}

/// A mailbox as the server lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMailbox {
    pub server: ServerMailboxRef,
    pub name: String,
    pub parent: Option<ServerMailboxRef>,
    pub role: Option<MailboxRole>,
    pub rights: MailboxRights,
}

/// A message's server-side metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMessage {
    pub server: ServerMessageRef,
    pub mailboxes: Vec<ServerMailboxRef>,
    pub keywords: Vec<Keyword>,
    pub server_thread_id: Option<String>,
    pub received_at: UtcTimestamp,
    pub size: u64,
    /// Raw header block, when fetched with the metadata (parsed by `mime-codec`).
    pub headers: Option<Vec<u8>>,
}

/// Ask for what changed since a cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesRequest {
    pub scope: SyncScope,
    pub since: Option<SyncCursor>,
    /// Oldest received date synchronised in full (sync window).
    pub window_start: Option<UtcTimestamp>,
}

/// A batch of changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSet {
    pub upserted: Vec<RemoteMessage>,
    pub destroyed: Vec<ServerMessageRef>,
    pub cursor: SyncCursor,
    pub has_more: bool,
}

/// Either changes, or a demand to drop the scope's mapping and resync within the window
/// (IMAP `UIDVALIDITY` changed, JMAP `cannotCalculateChanges`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ChangesOutcome {
    Changes { changes: ChangeSet },
    ResyncRequired,
}

/// A pending operation resolved to server identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RemoteOp {
    SetKeyword { target: ServerMessageRef, keyword: Keyword },
    UnsetKeyword { target: ServerMessageRef, keyword: Keyword },
    PatchMailboxes { target: ServerMessageRef, add: Vec<ServerMailboxRef>, remove: Vec<ServerMailboxRef> },
    Delete { target: ServerMessageRef },
    UpsertDraft { replaces: Option<ServerMessageRef>, mailbox: ServerMailboxRef, raw: Vec<u8> },
}

/// What became of a remote operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum OpOutcome {
    /// Done; a created object's id when there is one.
    Applied { created: Option<ServerMessageRef> },
    /// The target no longer exists on the server: drop the op, never resurrect the message.
    TargetGone,
    /// The server's copy changed concurrently (state mismatch / `MODIFIED`).
    Conflict,
}

/// A message to submit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitRequest {
    pub raw: Vec<u8>,
    pub envelope_from: EmailAddress,
    pub recipients: Vec<EmailAddress>,
    /// Hold on the server until then (JMAP delayed submission / SMTP FUTURERELEASE).
    pub send_at: Option<UtcTimestamp>,
    /// JMAP `Identity` id to send as (shared mailbox Send-As).
    pub identity_id: Option<String>,
}

/// A successful submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitOutcome {
    pub scheduled_on_server: bool,
    /// Server id that allows cancelling a scheduled submission.
    pub submission_id: Option<String>,
}

/// Whether a failed submission may have reached the server: drives the outbox state machine
/// (`FailedRetryable` vs `UncertainNeedsReview`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmitPhase {
    /// Nothing could have been accepted: safe to retry.
    BeforeCommit,
    /// Transmission had begun: the outcome is unknown.
    AfterTransmissionStarted,
}

/// A failed submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code} ({phase:?})")]
pub struct SubmitError {
    pub code: ErrorCode,
    pub phase: SubmitPhase,
}

/// One server-side search criterion (JMAP `Email/query` filter / IMAP `SEARCH` key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "c", content = "v", rename_all = "snake_case")]
pub enum SearchCriterion {
    Text(String),
    From(String),
    To(String),
    Subject(String),
    HasAttachment,
    Unread,
    After(UtcTimestamp),
    Before(UtcTimestamp),
}

/// A server search (criteria are ANDed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSearch {
    pub criteria: Vec<SearchCriterion>,
    pub mailbox: Option<ServerMailboxRef>,
}

/// One page of server hits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage {
    pub hits: Vec<RemoteMessage>,
    pub total: Option<u64>,
}

/// One connected account's server. All errors are [`ErrorCode`]s; TLS is mandatory and never
/// downgraded (`tls_handshake_failed` / `starttls_refused`).
#[async_trait]
pub trait MailBackend: Send + Sync {
    async fn capabilities(&self) -> Result<AccountCapabilities, ErrorCode>;
    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>, ErrorCode>;
    async fn fetch_changes(&self, request: &ChangesRequest) -> Result<ChangesOutcome, ErrorCode>;
    /// The full RFC 5322 bytes of one message.
    async fn fetch_raw(&self, message: &ServerMessageRef) -> Result<Vec<u8>, ErrorCode>;
    async fn apply_op(&self, op: &RemoteOp) -> Result<OpOutcome, ErrorCode>;
    async fn submit(&self, request: &SubmitRequest) -> Result<SubmitOutcome, SubmitError>;
    /// Cancels a server-held scheduled submission (JMAP `undoStatus = canceled`).
    async fn cancel_submission(&self, submission_id: &str) -> Result<(), ErrorCode>;
    async fn search(&self, query: &ServerSearch, page: Page) -> Result<SearchPage, ErrorCode>;
}
