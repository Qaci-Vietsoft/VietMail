//! The mail server port: one implementation per protocol family (JMAP; IMAP/SMTP), and later
//! Microsoft Graph behind the same trait (resolved decision OQ1).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vietmail_core_types::{
    AccountCapabilities, EmailAddress, ErrorCode, Keyword, MailboxRole, RequiredCapability, ServerMailboxRef,
    ServerMessageRef, UtcTimestamp,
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

/// A Sieve script stored on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SieveScriptText {
    pub name: String,
    pub active: bool,
    pub content: String,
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
    /// Servers that cannot report expunges (IMAP without QRESYNC) list every message still in
    /// the scope instead: each locally mapped ref of the scope missing here was expunged.
    #[serde(default)]
    pub present: Option<Vec<ServerMessageRef>>,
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
    /// Sets and clears keywords in one atomic patch (shared-mailbox workflow), optionally only
    /// if nobody changed the message since `guard` ([`OpOutcome::Conflict`] otherwise; JMAP
    /// retries silently when only *other* messages changed).
    PatchKeywords { target: ServerMessageRef, set: Vec<Keyword>, unset: Vec<Keyword>, guard: Option<ConcurrencyGuard> },
}

/// What the client last saw, for optimistic concurrency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConcurrencyGuard {
    /// JMAP `Email` state (`ifInState`).
    JmapState { state: String },
    /// IMAP CONDSTORE mod-sequence of the message (`UNCHANGEDSINCE`).
    ImapModseq { modseq: u64 },
}

/// A sending identity (JMAP `Identity`; IMAP accounts expose their own address only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteIdentity {
    pub id: String,
    pub name: String,
    pub email: EmailAddress,
    pub text_signature: String,
    pub html_signature: String,
}

/// Another principal's account this user may open (JMAP Sharing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSharedAccount {
    pub account_id: String,
    pub name: String,
    pub read_only: bool,
}

/// Why [`MailBackend::wait_for_change`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushSignal {
    /// The server announced a change: sync now.
    Changed,
    /// Nothing happened within the timeout.
    Idle,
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
    /// Starred (Gmail) / `\Flagged` / `$flagged`.
    Flagged,
    After(UtcTimestamp),
    Before(UtcTimestamp),
    /// Messages the inner criterion does not match.
    Not(Box<SearchCriterion>),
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
    /// Initial IMAP listing, newest UIDs first. Carry the SELECT snapshot and remaining
    /// UIDs in memory only. A caller must defer saving the cursor until the last page.
    async fn initial_page(
        &self,
        request: &ChangesRequest,
        _remaining: Option<(SyncCursor, Vec<u32>)>,
    ) -> Result<(ChangesOutcome, Option<(SyncCursor, Vec<u32>)>), ErrorCode> {
        Ok((self.fetch_changes(request).await?, None))
    }
    /// The full RFC 5322 bytes of one message.
    async fn fetch_raw(&self, message: &ServerMessageRef) -> Result<Vec<u8>, ErrorCode>;
    /// The full bytes of several messages, one result per message in order (sync downloads
    /// the new messages of a batch at once). Backends that can batch the download override
    /// this; the default asks [`Self::fetch_raw`] one message at a time.
    async fn fetch_raw_many(&self, messages: &[ServerMessageRef]) -> Vec<Result<Vec<u8>, ErrorCode>> {
        let mut out = Vec::with_capacity(messages.len());
        for message in messages {
            out.push(self.fetch_raw(message).await);
        }
        out
    }
    async fn apply_op(&self, op: &RemoteOp) -> Result<OpOutcome, ErrorCode>;
    async fn submit(&self, request: &SubmitRequest) -> Result<SubmitOutcome, SubmitError>;
    /// Cancels a server-held scheduled submission (JMAP `undoStatus = canceled`).
    async fn cancel_submission(&self, submission_id: &str) -> Result<(), ErrorCode>;
    async fn search(&self, query: &ServerSearch, page: Page) -> Result<SearchPage, ErrorCode>;

    async fn create_mailbox(&self, name: &str, parent: Option<&ServerMailboxRef>) -> Result<ServerMailboxRef, ErrorCode>;
    /// Renames a mailbox and, with `new_parent: Some(..)`, moves it (`Some(None)`: to the top
    /// level). Returns the mailbox's (possibly new) reference.
    async fn rename_mailbox(
        &self,
        target: &ServerMailboxRef,
        new_name: &str,
        new_parent: Option<Option<&ServerMailboxRef>>,
    ) -> Result<ServerMailboxRef, ErrorCode>;
    /// Deletes an empty mailbox. System folders must be refused by the caller beforehand.
    async fn delete_mailbox(&self, target: &ServerMailboxRef) -> Result<(), ErrorCode>;

    async fn identities(&self) -> Result<Vec<RemoteIdentity>, ErrorCode>;
    /// Pushes the default signature pair (`Identity/set`); `capability_missing { identities }`
    /// where the server has no identities.
    async fn set_signature(&self, identity_id: &str, text: &str, html: &str) -> Result<(), ErrorCode>;
    /// Installs compiled Sieve rules as their own script, included from the active one without
    /// replacing it; `capability_missing { sieve }` where unsupported.
    async fn install_rules(&self, script: &str) -> Result<(), ErrorCode>;
    /// Installs `script` as the personal script `name`, included from the active script (which
    /// stays active and otherwise unchanged), like [`MailBackend::install_rules`] does for the
    /// rules. Default: `capability_missing { sieve }`.
    async fn install_included(&self, name: &str, script: &str) -> Result<(), ErrorCode> {
        let _ = (name, script);
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Sieve })
    }
    /// Every Sieve script on the server with its content (to audit `redirect`s). Default:
    /// `capability_missing { sieve }`.
    async fn sieve_scripts(&self) -> Result<Vec<SieveScriptText>, ErrorCode> {
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Sieve })
    }
    /// Replaces the content of an existing script `name`, leaving which script is active alone.
    /// Default: `capability_missing { sieve }`.
    async fn put_sieve_script(&self, name: &str, content: &str) -> Result<(), ErrorCode> {
        let _ = (name, content);
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Sieve })
    }
    /// Shared accounts the user may mount.
    async fn shared_accounts(&self) -> Result<Vec<RemoteSharedAccount>, ErrorCode>;
    /// Request a clean end to the current push wait. If true, keep polling it
    /// through the acknowledgement while processing the local change.
    fn interrupt_idle(&self) -> bool {
        false
    }

    /// Blocks until the server pushes a change (IMAP IDLE / JMAP EventSource) or `timeout`.
    async fn wait_for_change(&self, timeout: Duration) -> Result<PushSignal, ErrorCode>;

    /// A backend working on one of [`MailBackend::shared_accounts`], with the same server and
    /// credentials. Default: `capability_missing { sharing }`.
    fn open_shared(&self, shared: &RemoteSharedAccount) -> Result<Arc<dyn MailBackend>, ErrorCode> {
        let _ = shared;
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Sharing })
    }
}
