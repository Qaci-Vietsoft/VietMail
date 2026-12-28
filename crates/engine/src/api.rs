//! The frontend contract: commands, queries, their results and the domain events.
//!
//! Everything is a serde DTO with stable ids; failures are [`ErrorCode`]s (never localised
//! text). A frontend (CLI, egui, a future unified UI over IPC) consumes these unchanged.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use vietmail_core_types::{
    AccountId, AccountRecord, AiAudience, AiComposeMode, AiLanguage, AiProviderConfig, AiSummary, AiTone, AiTranslation,
    AttachmentBlockReason, AuthWarning, CalendarEvent, DictationEvent, DictationTarget, DisplayBlock, DraftId,
    EmailAddress,
    EInvoiceSummary, ErrorCode, ForwardingAlert, ForwardingSource, ItipMethod, Keyword, MailboxId, MessageId, OutboxItemId, OutboxState, PartStat, PendingOpId,
    ImmersiveReaderDocument, PhishingWarning, PrintDocument, ReadAloudStatus, RsvpResponse, SafeFileName, SignatureReport,
    RuleId, SpeechLocale, SpeechRate, SuiteApp, ThreadId, UtcTimestamp,
};
use vietmail_model::{AutoReply, Focus, QuickStep, Rule, SalutationPart, SweepMode};
use vietmail_ports::{
    BlobRef, CertMetadata, KeyHandle, MailboxRecord, MailboxRights, MessageRecord, OutboxItem, Page, RemoteMessage,
    SecretString, SpellDiagnostic,
};

/// A state-changing request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    /// Pull server changes, then push queued operations, for one account.
    SyncNow { account: AccountId },
    /// Fetch the next page beyond the local sync window, without advancing sync state.
    LoadOlder { account: AccountId, mailbox: MailboxId, page_size: usize },
    /// Credentials were renewed: resume automatic sync and sending for the account.
    ResumeAccount { account: AccountId },
    /// Forget an account: its secrets always, its local data when `purge_local_data`.
    /// Shared mailboxes mounted under it go with it.
    RemoveAccount { account: AccountId, purge_local_data: bool },
    /// Mount (and unmount) the shared mailboxes the server grants this account.
    RefreshSharedMailboxes { account: AccountId },

    // ---- messages (queued as idempotent pending operations) ----------------------------
    SetKeyword { account: AccountId, message: MessageId, keyword: Keyword, set: bool },
    MoveMessage { account: AccountId, message: MessageId, from: MailboxId, to: MailboxId },
    DeleteMessage { account: AccountId, message: MessageId },
    AddLabel { account: AccountId, message: MessageId, label: String },
    RemoveLabel { account: AccountId, message: MessageId, label: String },
    /// Download the full message (outside the sync window, or a server search hit's body).
    LoadBody { account: AccountId, message: MessageId },
    /// Store a server search hit locally, with its body.
    OpenServerHit { account: AccountId, hit: RemoteMessage },
    /// Shared-mailbox workflow: the complete new state (no status = new, no assignee =
    /// unassigned), sent as one atomic, concurrency-guarded keyword patch.
    SetWorkflow { account: AccountId, message: MessageId, status: Option<String>, assignee: Option<String> },
    /// Pins (or unpins) a message: keyword `vm-pinned`. With `pinned_first`, conversations
    /// holding a pinned message come first in [`Query::Threads`].
    SetPinned { account: AccountId, message: MessageId, pinned: bool },
    /// Takes an `Inbox` message out of the Inbox without deleting it: into the `Archive` folder
    /// (the server's Archive role, else a top-level folder named `Archive`, created on first
    /// use), or on Gmail by removing the `Inbox` label (the message stays in All Mail). Never
    /// into Trash.
    ArchiveMessage { account: AccountId, message: MessageId },
    /// Undo of [`Command::ArchiveMessage`]: back into `Inbox` (out of the Archive folder; on
    /// Gmail the `Inbox` label returns). Already in `Inbox`: done, nothing queued.
    UnarchiveMessage { account: AccountId, message: MessageId },
    /// One-button report: `$junk` set (`$notjunk` removed), moved to `Junk` through
    /// `pending-ops`, its images blocked at once, and [`DomainEvent::MessageReported`] emitted.
    ReportMessage { account: AccountId, message: MessageId, kind: ReportKind },
    /// Undo of [`Command::ReportMessage`]: `$junk` removed, `$notjunk` back when `notjunk`, and
    /// the message back in `mailboxes` (where it was before) and out of `Junk`, through
    /// `pending-ops`. The report sends nothing else, so nothing else needs taking back.
    UnreportMessage { account: AccountId, message: MessageId, mailboxes: Vec<MailboxId>, notjunk: bool },
    /// "Không phải thư rác": `$notjunk` set (`$junk` removed) and, when the message is in
    /// `Junk`, moved from there into `Inbox`, all through `pending-ops` (works offline).
    MarkNotJunk { account: AccountId, message: MessageId },
    /// The user confirmed unsubscribing from a mailing list: one RFC 8058 one-click `POST`, or a
    /// draft to the list's `mailto:` address ([`CommandResult::Draft`]). Refused in Junk, for a
    /// reported message and on `dmarc=fail` (`unsubscribe_unavailable`). Reading a message never
    /// unsubscribes.
    Unsubscribe { account: AccountId, message: MessageId },

    // ---- folders (online) ----------------------------------------------------------------
    CreateFolder { account: AccountId, name: String, parent: Option<MailboxId> },
    RenameFolder { account: AccountId, mailbox: MailboxId, name: String },
    MoveFolder { account: AccountId, mailbox: MailboxId, parent: Option<MailboxId> },
    DeleteFolder { account: AccountId, mailbox: MailboxId },

    /// Hides the message from `Inbox` until `wake_at` (later than now), when it comes back
    /// unread at the top and [`DomainEvent::SnoozeWokeUp`] is emitted. Works offline.
    Snooze { account: AccountId, message: MessageId, wake_at: UtcTimestamp },
    /// Clears `sender`'s mail out of `mailbox` into `to` ([`SweepMode`]); see
    /// [`Query::SweepTargets`] for what it would move.
    Sweep { account: AccountId, mailbox: MailboxId, sender: EmailAddress, mode: SweepMode, to: MailboxId },
    /// Replaces the account's Quick Steps (checked as a whole).
    SaveQuickSteps { account: AccountId, steps: Vec<QuickStep> },
    /// Runs the Quick Step `name` on `message`, shown in `mailbox`.
    RunQuickStep { account: AccountId, name: String, message: MessageId, mailbox: MailboxId },
    /// "Always move this sender to Focused / Other"; `None` removes the choice.
    SetFocusOverride { account: AccountId, sender: EmailAddress, focus: Option<Focus> },
    /// Brings a snoozed message back now (no event).
    Unsnooze { account: AccountId, message: MessageId },

    /// Sends the read receipt the sender asked for (through the outbox) and marks the message
    /// `$MDNSent`.
    SendReadReceipt { account: AccountId, message: MessageId },
    /// Marks the request answered without sending anything.
    DeclineReadReceipt { account: AccountId, message: MessageId },
    /// Automatic replies, installed on the server as their own Sieve script (`vacation`);
    /// `capability_missing { auto_reply }` without server Sieve vacation.
    SetAutoReply { account: AccountId, reply: AutoReply },
    /// Accepts a forwarding outside the organisation ([`ForwardingAlert`]): no alert again.
    ConfirmForwarding { account: AccountId, target: String },
    /// Turns that forwarding off (the rule action, or the server `redirect`, becomes `keep`).
    DisableForwarding { account: AccountId, target: String },

    // ---- rules ---------------------------------------------------------------------------
    /// Sieve-capable accounts get a compiled script installed beside the active one; the others
    /// run the rules on new `Inbox` mail during sync.
    SaveRules { account: AccountId, rules: Vec<Rule> },

    // ---- compose -------------------------------------------------------------------------
    /// Stores attachment content; the returned reference goes into [`DraftContent`].
    PutAttachment { account: AccountId, data: Vec<u8> },
    CreateDraft { account: AccountId, kind: DraftKind },
    /// [`Command::CreateDraft`] on behalf of an outside agent (the MCP gateway): the draft carries
    /// [`Draft::created_by_agent`] until it is sent, so the user reviews it and sends it by hand.
    CreateAgentDraft { account: AccountId, kind: DraftKind },
    UpdateDraft { account: AccountId, draft: DraftId, content: DraftContent },
    /// Saves draft edits locally and queues the server upload without waking background sync
    /// (batched with the next sync pass).
    AutosaveDraft { account: AccountId, draft: DraftId, content: DraftContent },
    /// Moves the draft to another sending account (the signature follows unless edited).
    ChangeDraftFrom { account: AccountId, draft: DraftId, to_account: AccountId },
    DiscardDraft { account: AccountId, draft: DraftId },
    SetSignatures { account: AccountId, signatures: Signatures },
    SaveTemplate { account: AccountId, content: DraftContent },
    /// Uploads the draft's largest attachments to the account's cloud storage, until the ones
    /// left weigh no more than the configured threshold (20 MiB), and replaces them with
    /// [`CloudLink`]s written into the text and HTML bodies. `capability_missing
    /// { cloud_upload }` without storage on the account or an uploader in the engine.
    ConvertAttachmentsToLinks { account: AccountId, draft: DraftId },

    // ---- outbox --------------------------------------------------------------------------
    /// Refused with `possible_missing_attachment` when the subject or the new text (quotes
    /// excluded) mentions an attachment and the draft has none, unless
    /// `acknowledge_no_attachment`.
    Send {
        account: AccountId,
        draft: DraftId,
        schedule: SendSchedule,
        #[serde(default)]
        acknowledge_no_attachment: bool,
    },
    /// Undo send / cancel a locally held schedule: back to Draft, nothing transmitted.
    UndoSend { account: AccountId, item: OutboxItemId },
    /// Cancels a scheduled send, on the server when it holds it.
    CancelScheduled { account: AccountId, item: OutboxItemId },
    RetrySend { account: AccountId, item: OutboxItemId },
    ResolveReview { account: AccountId, item: OutboxItemId, resolution: ReviewResolution },
    /// Dispatch every due outbox item now (the background worker does this on its own).
    ProcessOutbox { account: AccountId },

    // ---- security (S/MIME, OpenPGP) -------------------------------------------------------
    /// Decrypts and verifies a message and converts it for display. The plaintext exists only
    /// in the returned view (RAM): never in a blob, the store or the search index.
    ReadMessage { account: AccountId, message: MessageId },

    StartReadAloud {
        account: AccountId,
        message: MessageId,
        #[serde(default)]
        locale: SpeechLocale,
        #[serde(default)]
        rate: SpeechRate,
    },
    PauseReadAloud,
    ResumeReadAloud,
    StopReadAloud,
    StartDictation {
        #[serde(default)]
        locale: SpeechLocale,
    },
    PauseDictation,
    StopDictation,
    PollDictation,
    /// Inserts a chunk into the saved draft's field and returns an editor buffer. Feed each
    /// hypothesis the same anchor and save finalized edits through `UpdateDraft`.
    ApplyDictation {
        account: AccountId,
        draft: DraftId,
        target: DictationTarget,
        cursor_char: usize,
        text: String,
        is_final: bool,
    },

    // ---- print ---------------------------------------------------------------------------
    /// Builds the message's print document and its static page ([`CommandResult::Print`]),
    /// with no script and remote images only for explicitly allowed senders,
    /// never in `Junk` or for a message with a decrypted part. Needs no
    /// print service (save as HTML, or print from the frontend).
    ExportPrint { account: AccountId, message: MessageId },
    /// [`Command::ExportPrint`], then hands the result to the OS print service.
    /// `capability_missing { print_service }` when none is wired (checked before reading).
    PrintMessage { account: AccountId, message: MessageId },
    /// Imports a `.p12` / `.pfx` into the OS certificate store as the account's S/MIME identity;
    /// only its public metadata is kept.
    ImportPkcs12 { account: AccountId, pfx: Vec<u8>, password: Pkcs12Password },
    /// Selects an existing S/MIME key by its OS handle, including a non-extractable token key.
    SetSmimeIdentity { account: AccountId, handle: KeyHandle },
    /// The account's OpenPGP certificate and the `gpg-agent` keygrips of its signing key and
    /// encryption subkey.
    SetPgpIdentity { account: AccountId, certificate: Vec<u8>, signing: KeyHandle, decryption: KeyHandle },
    /// The account's own OpenPGP certificate (exported from Kleopatra): the keygrips of its
    /// signing key and encryption subkey are found in `gpg-agent`, then as [`Command::SetPgpIdentity`]
    /// ([`CommandResult::Keys`]). `crypto_identity_missing` when Gpg4win does not hold its secret key.
    UseOwnPgpKey { account: AccountId, certificate: Vec<u8> },
    /// Adds OpenPGP public keys (armored or binary) to the keyring, `Unverified` until confirmed.
    ImportPublicKey { account: AccountId, data: Vec<u8> },
    /// The user compared the fingerprint out of band: the key becomes `Verified`.
    ConfirmKeyFingerprint { account: AccountId, fingerprint: String },
    /// `allow`: always show this sender's remote images (reading pane and print). Counts in the
    /// reading pane only while the account's server vouches for the sender (DKIM / DMARC pass).
    /// `!allow`: never show them. Either replaces the other.
    AllowRemoteImages { account: AccountId, sender: String, allow: bool },
    /// The account's sender-checking settings.
    SetSecurityPolicy { account: AccountId, policy: SecurityPolicy },

    // ---- VietSoft Suite (suite-integrations) ---------------------------------------------
    /// Answers the meeting invitation (`METHOD:REQUEST`) of a message: an iMIP `METHOD:REPLY`
    /// to the organiser goes out through the outbox at once, then the event goes to
    /// `VietCalendar` ([`CommandResult::InvitationAnswered`]). Nothing reaches the calendar
    /// without this explicit answer. `invalid_input { calendar }` when the message holds no
    /// answerable invitation.
    RespondToInvitation { account: AccountId, message: MessageId, response: RsvpResponse },
    /// The organiser cancelled (`METHOD:CANCEL`): the user removes the event from `VietCalendar`.
    /// `capability_missing { calendar_bridge }` without the bridge.
    RemoveCancelledEvent { account: AccountId, message: MessageId },
    /// Saves attachment `index` ([`Query::Attachments`]) into `dir`, with Mark-of-the-Web, never
    /// overwriting a file ([`CommandResult::SavedFile`]).
    SaveAttachment { account: AccountId, message: MessageId, index: u32, dir: PathBuf },
    /// Opens an office attachment in its VietSoft Suite application: dangerous-file checks,
    /// macro and magic-byte checks, a copy with Mark-of-the-Web in the quarantined open folder,
    /// then the launcher ([`CommandResult::OpenedFile`]). `capability_missing { suite_app }` when
    /// the application is not installed; never a shell or a file association.
    OpenAttachment { account: AccountId, message: MessageId, index: u32 },

    // ---- AI assistant (ai-and-mcp: BYOK cloud or a local model; never sends mail) -------
    /// Sets the account's AI provider. The endpoint policy is checked ([`AiProviderConfig::validate`]:
    /// cloud over `https://` only, local on a loopback address only). `api_key` goes to the OS
    /// secret store, never into the configuration: `None` keeps the stored key while provider and
    /// endpoint stay the same (it is dropped otherwise), an empty key removes it. A cloud provider
    /// without a key is refused (`invalid_input { ai_api_key }`). There is no OAuth sign-in.
    ConfigureAi {
        account: AccountId,
        config: AiProviderConfig,
        #[serde(default)]
        api_key: Option<AiApiKey>,
    },
    /// Forgets the AI provider and its key.
    ClearAi { account: AccountId },
    /// Summarises the conversation holding `message` ([`CommandResult::AiSummary`]) from the
    /// sanitised display text of its messages, inside untrusted-data markers. With a cloud
    /// provider, `encrypted_content_blocked_for_cloud_ai` when any message of the conversation is
    /// (or decrypts from) S/MIME or OpenPGP, before anything is sent. `capability_missing
    /// { ai_assistant }` when no provider is configured, enabled or wired.
    SummarizeThread {
        account: AccountId,
        message: MessageId,
        #[serde(default)]
        language: AiLanguage,
    },
    /// Translates a message's display text ([`CommandResult::AiTranslation`]); same rules as
    /// [`Command::SummarizeThread`].
    TranslateMessage {
        account: AccountId,
        message: MessageId,
        #[serde(default)]
        target: AiLanguage,
    },
    /// Rewrites the new text of a draft (quoted history kept) for `tone` and `audience` and
    /// saves it ([`CommandResult::Draft`]): the result is only ever a draft. With a cloud provider,
    /// blocked for a draft to be encrypted or answering encrypted mail.
    RewriteDraft {
        account: AccountId,
        draft: DraftId,
        tone: AiTone,
        audience: AiAudience,
        #[serde(default)]
        language: AiLanguage,
    },
    /// "Viết cùng AI": the user's `request` applied to the new text of a draft
    /// ([`CommandResult::AiComposed`]): writes the body of an empty draft (with the mail replied to
    /// as context), else revises `selection` (a part of the new text) or the whole new text. The
    /// quoted history is never sent as text to change and the draft is not modified: the
    /// frontend puts the answer in place. Blocked as [`Command::RewriteDraft`].
    ComposeWithAi {
        account: AccountId,
        draft: DraftId,
        request: String,
        #[serde(default)]
        selection: Option<String>,
        #[serde(default)]
        language: AiLanguage,
    },
    /// At most three short replies to a message, in its forms of address
    /// ([`CommandResult::SmartReplies`]); same rules as [`Command::SummarizeThread`].
    SuggestReplies {
        account: AccountId,
        message: MessageId,
        #[serde(default)]
        language: AiLanguage,
    },
    /// The user chose a suggestion: a `Reply` draft to `message` starting with `text`
    /// ([`CommandResult::Draft`]), left for the user to edit and send. Nothing is queued in the
    /// outbox.
    CreateSmartReplyDraft { account: AccountId, message: MessageId, text: String },
}

/// What a one-button report says about a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
    Spam,
    Phishing,
}

/// Per-account sender-checking settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityPolicy {
    /// Mail from these domains (and their subdomains) is internal; anything else carries
    /// [`PhishingWarning::ExternalSender`]. An empty list defaults to the account's own
    /// domain except on personal Gmail, where external sender labels are opt-in.
    #[serde(default)]
    pub organization_domains: Vec<String>,
    /// The `authserv-id` the account's receiving server writes into `Authentication-Results`.
    /// Without it no SPF / DMARC verdict is trusted (and none is reported).
    #[serde(default)]
    pub authserv_id: Option<String>,
    /// Whether the reading pane loads remote images by itself.
    #[serde(default)]
    pub remote_images: RemoteImagesMode,
}

/// The "Ảnh từ xa" setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteImagesMode {
    /// Luôn hiện: every message's remote images load when it is opened.
    Always,
    /// Hỏi trước khi hiện (the default, decided 17/12): placeholders until the user shows them
    /// for the message, always for the sender, or switches to [`Self::Always`]. A remote image
    /// tells its server the message was opened.
    #[default]
    Ask,
}

/// What the reading pane does with a message's remote images.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteImagesStatus {
    /// They load (setting "Luôn hiện", or the sender is allowed and vouched for).
    #[default]
    Shown,
    /// They wait for the user (setting "Hỏi trước khi hiện").
    Ask,
    /// The user never wants this sender's images.
    SenderBlocked,
    /// Junk or a decrypted message: never loaded, nothing overrides it.
    Never,
}

/// The remote-image decision of a message, for the reading pane.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteImagesView {
    pub status: RemoteImagesStatus,
    /// The sender is on the "always show" list (whether or not it counts).
    pub sender_allowed: bool,
    /// The account's server says the sender's domain passed DKIM / DMARC.
    pub sender_vouched: bool,
}

/// How unsubscribing from a mailing-list message would happen, once the user confirms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum UnsubscribeOption {
    /// One RFC 8058 `POST` to this `https://` URL.
    OneClick { url: String },
    /// A draft to the list's `mailto:` URI.
    Mailto { uri: String },
}

/// The password of a `.p12` / `.pfx`: wiped from memory on drop, never printed, and serialized
/// as an empty string (a command echoed or logged does not carry it).
#[derive(Clone, PartialEq, Eq)]
pub struct Pkcs12Password(pub SecretString);

impl Pkcs12Password {
    #[must_use]
    pub fn new(password: String) -> Self {
        Self(SecretString::new(password))
    }
}

impl std::fmt::Debug for Pkcs12Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pkcs12Password([redacted])")
    }
}

impl Serialize for Pkcs12Password {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("")
    }
}

impl<'de> Deserialize<'de> for Pkcs12Password {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// A BYOK API key: wiped from memory on drop, never printed, and serialized as an empty string
/// (a command echoed or logged does not carry it).
#[derive(Clone, PartialEq, Eq)]
pub struct AiApiKey(pub SecretString);

impl AiApiKey {
    #[must_use]
    pub fn new(key: String) -> Self {
        Self(SecretString::new(key))
    }
}

impl std::fmt::Debug for AiApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AiApiKey([redacted])")
    }
}

impl Serialize for AiApiKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("")
    }
}

impl<'de> Deserialize<'de> for AiApiKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// What a command produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum CommandResult {
    Done,
    Synced { report: SyncReport },
    OlderLoaded { loaded: usize, more_on_server: bool },
    Mailbox { mailbox: MailboxId },
    Message { message: MessageId },
    Body { raw: Vec<u8> },
    Attachment { blob: BlobRef },
    Draft { draft: Box<Draft> },
    Outbox { item: Box<OutboxItem> },
    SharedMounted { accounts: Vec<AccountId> },
    /// `pushed`: the default pair also reached the server (`Identity/set`).
    SignaturesSaved { pushed: bool },
    /// Rules were installed on the server (`true`) or will run on this client.
    RulesSaved { on_server: bool },
    /// How many messages a Sweep moved, which ones, and the rule it saved for the mail still
    /// to come (`move_all_and_future`).
    Swept {
        moved: u32,
        #[serde(default)]
        messages: Vec<MessageId>,
        #[serde(default)]
        rule: Option<RuleId>,
    },
    /// Someone else changed the message first; nothing was overwritten.
    Conflict { conflict: Conflict },
    /// A message ready to read.
    Reading { view: Box<MessageView> },
    /// The public metadata of an imported certificate.
    Certificate { metadata: CertMetadata },
    /// Fingerprints of the OpenPGP keys added.
    Keys { fingerprints: Vec<String> },
    /// A message ready to print: the document and its static page (Vietnamese labels; a
    /// frontend in another language calls `vietmail_html_blocks::print_html` on the document).
    Print { document: Box<PrintDocument>, html: String },
    DictationEvents { events: Vec<DictationEvent> },
    DictationApplied { text: String, cursor_char: usize },
    /// The RSVP reply is in the outbox; what became of the `VietCalendar` hand-off.
    InvitationAnswered { item: Box<OutboxItem>, calendar: CalendarSync },
    /// An attachment written to disk (with Mark-of-the-Web).
    SavedFile { path: PathBuf },
    /// An attachment handed to its Suite application.
    OpenedFile { app: SuiteApp, path: PathBuf },
    /// A conversation summary and how many messages it covers.
    AiSummary { summary: AiSummary, messages: u32 },
    AiTranslation { translation: AiTranslation },
    /// At most three reply suggestions (may be empty).
    SmartReplies { suggestions: Vec<String> },
    /// The text "Viết cùng AI" wrote (`\n` line ends): the new body (`write`, `revise`) or the
    /// replacement of the selected part (`selection`).
    AiComposed { text: String, mode: AiComposeMode },
}

/// What became of handing an answered invitation to `VietCalendar`. The reply is sent whatever
/// happens here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CalendarSync {
    Synced,
    Failed { error: ErrorCode },
    /// No `VietCalendar` bridge in this installation.
    Missing,
}

/// Whether an invitation comes from someone the user deals with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvitationApproval {
    /// The organiser is someone the user wrote to, or inside the organisation with no warning.
    Trusted,
    /// From a stranger: shown with a warning, and only an explicit answer touches the calendar.
    PendingApproval,
}

/// A meeting invitation (or its cancellation) found in a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvitationView {
    pub method: ItipMethod,
    pub event: CalendarEvent,
    pub approval: InvitationApproval,
    /// The account's attendee status as the organiser wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_status: Option<PartStat>,
    /// The answer the user already sent from this client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<RsvpResponse>,
    /// A `REQUEST` with an organiser who is not the user: [`Command::RespondToInvitation`] works.
    pub can_respond: bool,
}

/// A file attached to a stored message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentView {
    /// The handle for [`Command::SaveAttachment`] / [`Command::OpenAttachment`].
    pub index: u32,
    pub name: SafeFileName,
    pub size: u64,
    pub content_type: String,
    /// Why opening it directly is refused, if it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<AttachmentBlockReason>,
    /// The Suite application that opens it (only when not blocked and its content matches).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite_app: Option<SuiteApp>,
}

/// An iCalendar object a draft carries beside its body (the engine's RSVP replies only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarReply {
    pub method: String,
    pub text: String,
}

/// The secure-mail protocol of a message or a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecureProtocol {
    Smime,
    OpenPgp,
}

/// Signing / encryption chosen for a draft.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityOptions {
    pub protocol: Option<SecureProtocol>,
    pub sign: bool,
    pub encrypt: bool,
}

/// One signature found while reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureView {
    pub protocol: SecureProtocol,
    pub report: SignatureReport,
    /// The certificate subject (S/MIME) or key fingerprint (OpenPGP), when known.
    pub signer: Option<String>,
}

/// One body part of a message, as received (see [`MessageView::bodies`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyPart {
    /// `text/html` (else plain text).
    pub html: bool,
    pub text: std::sync::Arc<str>,
}

/// A message as displayed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageView {
    /// Every displayable part, converted in isolation (`PartBoundary` between parts).
    pub blocks: Vec<DisplayBlock>,
    /// The message's body parts as received, in order, for the local reader's own HTML layout
    /// (`mailcraft-html` reads them into display blocks: nothing in them runs or is fetched).
    /// Empty when any part was decrypted, so decrypted text is never copied out of its
    /// zeroized buffer: the reader then shows [`Self::blocks`]. Never in JSON.
    #[serde(skip)]
    pub bodies: Vec<BodyPart>,
    /// Validated MIME images for the local reader only. Never include part bytes in JSON.
    #[serde(skip)]
    pub inline_images: std::collections::BTreeMap<String, std::sync::Arc<[u8]>>,
    /// Names of the attached files, those inside decrypted parts included (sanitised).
    #[serde(default)]
    pub attachments: Vec<SafeFileName>,
    pub signatures: Vec<SignatureView>,
    /// Some part was decrypted: remote content is blocked for the whole message.
    pub decrypted: bool,
    /// Parts that could not be decrypted or verified, and why (`crypto_*` codes).
    pub problems: Vec<ErrorCode>,
    /// Sender and link warnings (external sender, look-alike domain, hidden address, link
    /// mismatch), to show before the user acts on the message.
    pub warnings: Vec<PhishingWarning>,
    /// Failed SPF / DMARC verdicts of the account's own server (see [`SecurityPolicy`]).
    pub auth_warnings: Vec<AuthWarning>,
    /// The unsubscribe button: absent in Junk, for a reported message, on `dmarc=fail`, or when
    /// the message offers no usable option. Showing it does nothing until
    /// [`Command::Unsubscribe`].
    pub unsubscribe: Option<UnsubscribeOption>,
    /// The meeting invitation of an unencrypted message (a malformed or oversize `.ics` is
    /// ignored: the message still displays).
    #[serde(default)]
    pub invitation: Option<InvitationView>,
    /// Absent in Junk, for the user's own messages, and once answered on any device.
    #[serde(default)]
    pub read_receipt: Option<ReadReceiptRequest>,
    /// Whether the reading pane loads remote images, and why.
    #[serde(default)]
    pub remote_images: RemoteImagesView,
}

/// A read-only request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Query {
    Accounts,
    Mailboxes { account: AccountId },
    Messages { account: AccountId, mailbox: MailboxId, page: Page },
    Message { account: AccountId, message: MessageId },
    Drafts { account: AccountId },
    Draft { account: AccountId, draft: DraftId },
    Signatures { account: AccountId },
    Templates { account: AccountId },
    Outbox { account: AccountId },
    /// Display names of keyword labels (plain IMAP), keyed by keyword.
    LabelNames { account: AccountId },
    /// Offline search (`from:` `to:` `subject:` `has:attachment` `is:unread` `after:` `before:`).
    Search { account: AccountId, query: String, mailbox: Option<MailboxId> },
    /// The same query on the server, minus what the local search already found.
    SearchServer { account: AccountId, query: String, mailbox: Option<MailboxId>, page: Page },
    /// The mailbox as conversations. With `pinned_first`, conversations holding a pinned
    /// message come first, each group in `sort` order.
    /// `focus` shows one tab of `Inbox` (ignored for any other folder).
    Threads {
        account: AccountId,
        mailbox: MailboxId,
        sort: ThreadSort,
        pinned_first: bool,
        page: Page,
        #[serde(default)]
        focus: Option<Focus>,
    },
    /// Account-wide conversations containing a message with this label, outside Junk and Trash.
    ThreadsByLabel { account: AccountId, label: String, sort: ThreadSort, pinned_first: bool, page: Page },
    QuickSteps { account: AccountId },
    /// The messages [`Command::Sweep`] would move now, without moving them.
    SweepTargets { account: AccountId, mailbox: MailboxId, sender: EmailAddress, mode: SweepMode },
    /// The people the user wrote to (`To`/`Cc` of `Sent`, senders of answered `Inbox` mail),
    /// for recipient suggestions in the compose window: most frequent first, then most recent.
    Correspondents { account: AccountId },
    /// The account's sender-checking settings, defaults filled in.
    SecurityPolicy { account: AccountId },
    /// The built-in Vietnamese student templates and their quick-fill fields.
    StudentTemplates,
    /// Spelling and grammar (`vs-proof-vi`, 3 tiers) of a draft's subject and plain text.
    /// `capability_missing { spell_checker }` when no checker runs; saving and sending never
    /// depend on it.
    SpellCheck { account: AccountId, draft: DraftId },
    /// The parts of the formal Vietnamese structure (`Kính gửi` / `Em là` / `Trân trọng`) the
    /// draft's new text lacks.
    SalutationCheck { account: AccountId, draft: DraftId },
    /// The readable text of a stored message (its `text/plain` part, else the visible text of
    /// its HTML) without decrypting anything: `None` when the message has an encrypted part
    /// anywhere (the clear parts around it included) or its body is not downloaded. For agents
    /// and AI, which must never see confidential mail.
    MessageText { account: AccountId, message: MessageId },
    /// The safe display text of a locally available message, for the human reader.
    ImmersiveReader { account: AccountId, message: MessageId },
    ReadAloudStatus,
    /// The files attached to a stored message, with what opening each would do. Empty when its
    /// body is not downloaded or the message is encrypted.
    Attachments { account: AccountId, message: MessageId },
    /// The XML e-invoices attached to a message (stored, unencrypted messages only).
    EInvoices { account: AccountId, message: MessageId },
    /// The attachments of a message whose name or text holds every word of a search `query`
    /// (stored, unencrypted messages only).
    AttachmentMatches { account: AccountId, message: MessageId, query: String },
    /// The summary table (bảng kê) of the invoices attached to `messages`.
    EInvoiceReport { account: AccountId, messages: Vec<MessageId>, format: ReportFormat },
    /// The account's filter rules as last saved ([`Command::SaveRules`]).
    Rules { account: AccountId },
    /// The snoozed messages, soonest wake time first.
    Snoozed { account: AccountId },
    /// The automatic reply as last saved, and whether the account supports one.
    AutoReply { account: AccountId },
    /// Forwarding outside the organisation waiting for the user's decision.
    ForwardingAlerts { account: AccountId },
    /// The account's AI provider and whether an API key is stored (the key itself never leaves
    /// the secret store).
    AiSettings { account: AccountId },
    /// The account's own S/MIME certificate and OpenPGP key, and the certificates with a private
    /// key in the Windows store (USB tokens included) that S/MIME can use ([`QueryResult::OwnKeys`]).
    OwnKeys { account: AccountId },
}

/// A certificate with a private key in the Windows store (or on a USB token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmimeCandidate {
    /// For [`Command::SetSmimeIdentity`].
    pub handle: KeyHandle,
    pub metadata: CertMetadata,
    /// The certificate allows Email Protection: only those can be chosen.
    pub email_protection: bool,
}

/// A built-in template, for the template picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateInfo {
    pub id: String,
    pub name: String,
    pub fields: Vec<TemplateFieldInfo>,
}

/// A quick-fill field of a built-in template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateFieldInfo {
    pub id: String,
    pub label: String,
    pub default: Option<String>,
}

/// Order of a conversation list. Ties go to the most recent activity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadSort {
    /// Most recent activity first.
    #[default]
    DateDesc,
    /// Oldest activity first.
    DateAsc,
    /// By the latest message's sender (display name, else address), A to Z.
    Sender,
    /// By subject without `Re:` / `Fwd:` prefixes, A to Z.
    Subject,
}

/// One conversation as a list row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadView {
    pub id: ThreadId,
    /// The conversation's messages in the query's mailbox scope, oldest first.
    pub messages: Vec<MessageId>,
    pub total: u64,
    pub unread: u64,
    /// Every sender, each once, in order of first message.
    pub participants: Vec<EmailAddress>,
    /// Some message of the conversation carries `vm-pinned`.
    pub pinned: bool,
    /// Some message of the conversation carries `$flagged`.
    pub flagged: bool,
    /// At least one message in scope is marked important by the server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub important: bool,
    /// At least one message in scope carries the junk keyword.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub junk: bool,
    /// The latest message's subject.
    pub subject: String,
    pub latest_at: UtcTimestamp,
    /// The start of the latest message's text; empty when its body is not stored or encrypted.
    pub snippet: String,
}

/// One XML attachment read as an invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoiceView {
    /// The attachment's index, as in [`AttachmentView::index`].
    pub index: u32,
    pub name: SafeFileName,
    /// `None` when the file is not a readable invoice; `error` says why (a DTD is refused).
    pub summary: Option<EInvoiceSummary>,
    pub error: Option<ErrorCode>,
    /// Trust checks for certificates embedded in a readable invoice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate_checks: Option<EInvoiceCertificateChecks>,
}

/// Certificate checks for the two XML signature roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoiceCertificateChecks {
    pub seller: EInvoiceCertificateCheck,
    pub tax_authority: EInvoiceCertificateCheck,
}

/// The trust result for the embedded certificate chain, independent of XML signature integrity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoiceCertificateCheck {
    pub status: EInvoiceCertificateStatus,
    pub signer: Option<vietmail_ports::CertMetadata>,
    pub revocation_checked: bool,
}

/// The result of checking an invoice's embedded signing certificate at the current time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EInvoiceCertificateStatus {
    Missing,
    Malformed,
    Valid,
    Untrusted,
    Expired,
    Revoked,
    Unavailable,
}

/// The format of an exported table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportFormat {
    /// UTF-8 with BOM, formula-safe cells.
    Csv,
    /// A JSON array of `EInvoiceSummary`.
    Json,
}

/// What a query returned.
// One short-lived value per query, moved once to the caller: boxing `Draft` would only change
// the public shape.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum QueryResult {
    Accounts { accounts: Vec<AccountView> },
    Mailboxes { mailboxes: Vec<MailboxView> },
    Messages { messages: Vec<MessageRecord> },
    Message { message: Option<MessageRecord> },
    Drafts { drafts: Vec<Draft> },
    Draft { draft: Option<Draft> },
    Signatures { signatures: Signatures },
    Outbox { items: Vec<OutboxItem> },
    LabelNames { labels: Vec<(String, String)> },
    ServerHits { hits: Vec<RemoteMessage>, total: Option<u64> },
    /// One page of conversations and how many the mailbox holds in all.
    Threads { threads: Vec<ThreadView>, total: u64 },
    QuickSteps { steps: Vec<QuickStep> },
    SweepTargets { messages: Vec<MessageId> },
    SecurityPolicy { policy: SecurityPolicy },
    StudentTemplates { templates: Vec<TemplateInfo> },
    /// Spans are byte ranges of the draft's `subject` and `text` respectively.
    SpellCheck { subject: Vec<SpellDiagnostic>, body: Vec<SpellDiagnostic> },
    Salutation { missing: Vec<SalutationPart> },
    MessageText { text: Option<String> },
    ImmersiveReader { document: ImmersiveReaderDocument },
    ReadAloudStatus { status: ReadAloudStatus },
    Attachments { attachments: Vec<AttachmentView> },
    EInvoices { invoices: Vec<EInvoiceView> },
    AttachmentMatches { names: Vec<SafeFileName> },
    EInvoiceReport { text: String },
    Rules { rules: Vec<Rule> },
    Snoozed { items: Vec<SnoozedView> },
    AutoReply { reply: Option<AutoReply>, available: bool },
    ForwardingAlerts { alerts: Vec<ForwardingAlert> },
    /// `config`: the provider in use; `standby`: the account's choice on the other side (a
    /// command-line tool while a key or link is in use, or the other way round), kept unused
    /// until the user switches back to it; `*has_api_key`: whether its key or link is stored.
    AiSettings {
        config: Option<AiProviderConfig>,
        has_api_key: bool,
        standby: Option<AiProviderConfig>,
        standby_has_key: bool,
    },
    /// `smime`/`pgp`: the identity in use (certificate, fingerprint), `None` when not set.
    /// `candidates` is empty when the store cannot be read (then `store_error` says why).
    OwnKeys {
        smime: Option<CertMetadata>,
        pgp: Option<String>,
        candidates: Vec<SmimeCandidate>,
        store_error: Option<ErrorCode>,
    },
    /// Ranked, one entry per address, with the latest display name seen; at most 500.
    Correspondents { people: Vec<EmailAddress> },
}

/// One account with its live status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountView {
    pub record: AccountRecord,
    pub status: AccountStatus,
    pub unread: u64,
}

/// Whether an account is being synchronised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Active,
    /// Credentials were refused: nothing is retried until [`Command::ResumeAccount`].
    AuthRequired,
    /// No server connection attached (local data only).
    Offline,
}

/// One mailbox with its counters and the user's rights.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxView {
    pub record: MailboxRecord,
    pub total: u64,
    pub unread: u64,
    pub rights: MailboxRights,
}

/// What a sync pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub new_messages: u32,
    pub updated_messages: u32,
    pub removed_messages: u32,
    pub ops_pushed: u32,
    /// Operations still queued (the server could not be reached).
    pub ops_pending: u32,
}

/// A signature (text and HTML versions).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureBlock {
    pub text: String,
    #[serde(default)]
    pub html: String,
}

/// An account's signatures: one for new mail (synchronised as the server identity's default
/// pair) and one for replies and forwards (kept locally: JMAP `Identity` has a single pair).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signatures {
    pub new_message: Option<SignatureBlock>,
    pub reply_forward: Option<SignatureBlock>,
}

/// How a draft starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DraftKind {
    New,
    Reply { message: MessageId, all: bool },
    Forward { message: MessageId, as_attachment: bool },
    /// A copy of a message of the `Templates` folder (the template stays untouched).
    FromTemplate { template: MessageId },
    /// A built-in student template ([`Query::StudentTemplates`]) with its quick-fill `fields`
    /// (field id → value); a field left out shows its default or `[Label]`.
    StudentTemplate {
        template: String,
        #[serde(default)]
        fields: BTreeMap<String, String>,
    },
}

/// The editable part of a draft.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftContent {
    #[serde(default)]
    pub to: Vec<EmailAddress>,
    #[serde(default)]
    pub cc: Vec<EmailAddress>,
    /// Envelope only, never written into the message headers.
    #[serde(default)]
    pub bcc: Vec<EmailAddress>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub text: String,
    /// Rich mode when present (`multipart/alternative`); plain text only otherwise.
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub attachments: Vec<DraftAttachment>,
    /// The signature block as the user left it; changing it marks the signature as edited.
    #[serde(default)]
    pub signature: Option<SignatureBlock>,
    /// Signing / encryption applied when the draft is sent.
    #[serde(default)]
    pub security: SecurityOptions,
    /// Files sent as download links ([`Command::ConvertAttachmentsToLinks`]), listed after the
    /// text and before the signature in both bodies.
    #[serde(default)]
    pub cloud_links: Vec<CloudLink>,
    /// "Direct replies to": the `Reply-To` addresses (empty: replies go to the sender).
    #[serde(default)]
    pub reply_to: Vec<EmailAddress>,
    /// Ask for a read receipt (`Disposition-Notification-To` set to the sending address).
    #[serde(default)]
    pub request_read_receipt: bool,
}

/// A snoozed message and when it comes back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnoozedView {
    pub message: MessageRecord,
    pub wake_at: UtcTimestamp,
}

/// A file in cloud storage instead of inside the message: uploaded by the engine, or by the user
/// who gave its link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudLink {
    pub filename: String,
    pub size: u64,
    /// `https://` only.
    pub url: String,
    /// `None`: not known (a link the user gave).
    #[serde(default)]
    pub expires_at: Option<UtcTimestamp>,
}

/// A file attached to a draft (content stored with [`Command::PutAttachment`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachment {
    pub filename: String,
    pub content_type: String,
    pub blob: BlobRef,
}

/// What sending a draft does to the original message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginAction {
    /// Mark it `$answered`.
    Answered,
    /// Mark it `$forwarded`.
    Forwarded,
}

/// The message a draft replies to or forwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftOrigin {
    pub account: AccountId,
    pub message: MessageId,
    pub action: OriginAction,
}

/// A draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub id: DraftId,
    pub account: AccountId,
    pub from: EmailAddress,
    /// JMAP identity to send as (the group identity inside a shared mailbox).
    pub identity_id: Option<String>,
    pub content: DraftContent,
    /// The user changed the inserted signature: it no longer follows the sending account.
    pub signature_edited: bool,
    /// Reply/forward drafts use the reply signature.
    pub is_reply: bool,
    /// Forward as attachment: the original message.
    pub forwarded_message: Option<BlobRef>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub origin: Option<DraftOrigin>,
    /// RFC 5322 `Message-ID` (without brackets), stable across saves.
    pub message_id: String,
    /// The copy in the account's `Drafts` folder.
    pub message: Option<MessageId>,
    /// In the outbox (sent or scheduled, not yet delivered).
    pub outbox: Option<OutboxItemId>,
    /// Saved apart because another device changed the same draft on the server.
    pub conflict_copy: bool,
    pub updated_at: UtcTimestamp,
    /// Written by an outside agent ([`Command::CreateAgentDraft`]); edits keep the mark.
    #[serde(default)]
    pub created_by_agent: bool,
    /// An RSVP reply's calendar part (set by the engine only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_reply: Option<Box<CalendarReply>>,
    /// A read receipt's report part (set by the engine only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_receipt: Option<Box<ReadReceiptReport>>,
}

/// What a read receipt reports (RFC 8098 `message/disposition-notification`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadReceiptReport {
    pub final_recipient: String,
    pub original_message_id: Option<String>,
}

/// The sender of a message asks for a read receipt. Never answered automatically: the user
/// sends it ([`Command::SendReadReceipt`]) or declines ([`Command::DeclineReadReceipt`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadReceiptRequest {
    /// Where the receipt would go.
    pub to: EmailAddress,
    /// That address is not the sender's: a receipt would tell a third party (RFC 8098 §2.1).
    pub differs_from_sender: bool,
}

/// When to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "when", rename_all = "snake_case")]
pub enum SendSchedule {
    Now,
    /// Hold for 5–30 seconds so the user can undo.
    UndoWindow { seconds: u32 },
    /// Scheduled send: held by the server when it can, else by this client.
    At { send_at: UtcTimestamp },
}

/// The user's decision on an item whose delivery is uncertain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewResolution {
    /// It did arrive (found in Sent / confirmed by the recipient).
    Delivered,
    SendAgain,
    /// Drop it from the outbox; the draft stays.
    Discard,
}

/// A concurrent change that was not overwritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Conflict {
    /// The server copy of a draft changed on another device: it is kept, and the local edit
    /// lives on as a separate draft.
    Draft { draft: DraftId },
    /// A shared-mailbox message's workflow changed first elsewhere; this is its current state.
    Workflow { message: MessageId, status: Option<String>, assignee: Option<String> },
}

/// Something that happened, for every subscriber.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DomainEvent {
    AccountAdded { account: AccountId },
    AccountRemoved { account: AccountId },
    SyncCompleted { account: AccountId, report: SyncReport },
    SyncFailed { account: AccountId, error: ErrorCode },
    MailboxesChanged { account: AccountId },
    MessageArrived { account: AccountId, message: MessageId },
    /// `state: None`: the item left the outbox (delivered, withdrawn or discarded).
    OutboxStateChanged { account: AccountId, item: OutboxItemId, state: Option<OutboxState> },
    /// Delivery is uncertain: never resent nor dropped without the user.
    OutboxNeedsReview { account: AccountId, item: OutboxItemId },
    ConflictDetected { account: AccountId, conflict: Conflict },
    /// Sign-in needed: automatic retries stopped.
    AuthRequired { account: AccountId },
    /// The server refused a queued operation; it was dropped and the next sync restores the
    /// server's state.
    OperationRejected { account: AccountId, op: PendingOpId, error: ErrorCode },
    /// The user reported a message as spam or phishing (a security event, for audit and
    /// statistics).
    MessageReported { account: AccountId, message: MessageId, kind: ReportKind },
    /// Mail is forwarded automatically outside the organisation (a new rule, or a `redirect`
    /// found on the server). High severity: offer [`Command::DisableForwarding`] at once.
    ExternalForwardingDetected { account: AccountId, target_address: String, source: ForwardingSource },
    /// A snoozed message is back in `Inbox` (unread).
    SnoozeWokeUp { account: AccountId, message: MessageId },
}

/// Failures of the engine are the language-neutral [`ErrorCode`]s.
pub type EngineError = ErrorCode;
