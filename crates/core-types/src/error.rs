//! The language-neutral error contract between Core and every frontend.
//!
//! Core never returns human text: each failure is an [`ErrorCode`] with typed parameters, and the
//! frontend renders it in the user's language. `Display` gives a stable English identifier for
//! logs only.

use serde::{Deserialize, Serialize};

use crate::{AccountId, MailboxId, MailboxRole};

/// Every failure Core reports. New variants may be added (`#[non_exhaustive]`); frontends must
/// keep a generic fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    // ---- storage ------------------------------------------------------------------------
    /// Local data failed an integrity check (bad checksum, hash mismatch, undecodable record).
    #[error("storage_corrupted")]
    StorageCorrupted,
    /// The local store was written by a newer format than this build understands.
    #[error("storage_format_unsupported")]
    StorageFormatUnsupported { found: u32, supported: u32 },
    /// Another process holds the local store.
    #[error("store_locked")]
    StoreLocked,
    /// A local file-system operation failed.
    #[error("storage_io")]
    StorageIo { kind: IoKind },

    // ---- network / auth -----------------------------------------------------------------
    /// TLS could not be established; nothing was sent in clear text.
    #[error("tls_handshake_failed")]
    TlsHandshakeFailed { kind: TlsFailureKind },
    /// The server refused or did not offer STARTTLS; the connection was abandoned.
    #[error("starttls_refused")]
    StarttlsRefused,
    /// Microsoft 365 tenant has SMTP AUTH disabled (`5.7.139`).
    #[error("smtp_auth_disabled_by_tenant")]
    SmtpAuthDisabledByTenant,
    /// Credentials are missing, expired or revoked: the user must sign in again.
    #[error("auth_required")]
    AuthRequired { account: AccountId },
    /// The network is unreachable or the server did not answer in time.
    #[error("network_unavailable")]
    NetworkUnavailable,
    /// OAuth sign-in failed before any token was issued.
    #[error("oauth_failed")]
    OAuthFailed { reason: OAuthFailure },
    /// A Gemini OAuth request failed after browser consent. Never include provider text.
    #[error("gemini_rejected")]
    GeminiRejected { status: u16, reason: GeminiFailure },

    // ---- protocol -----------------------------------------------------------------------
    /// The server sent data violating its protocol or a hostile-input bound of the codec.
    #[error("protocol_violation")]
    ProtocolViolation { protocol: Protocol },
    /// The server refused the request (IMAP `NO`/`BAD`, SMTP 5xx, JMAP method error) and no
    /// more specific code applies.
    #[error("server_rejected")]
    ServerRejected { protocol: Protocol },
    /// A temporary server failure (SMTP 4xx, HTTP 503, IMAP `[UNAVAILABLE]`): retry later.
    #[error("server_temporarily_unavailable")]
    ServerTemporarilyUnavailable { protocol: Protocol },
    /// A server or local device lacks a capability the operation needs.
    #[error("capability_missing")]
    CapabilityMissing { capability: RequiredCapability },
    /// An operating-system service failed (credential vault, browser, notifications, MotW).
    #[error("platform_failure")]
    PlatformFailure { service: PlatformService },

    // ---- permissions / policy -----------------------------------------------------------
    /// The server granted no right for this operation on that mailbox.
    #[error("permission_denied")]
    PermissionDenied { mailbox: MailboxId },
    /// Windows declined microphone access for dictation.
    #[error("microphone_permission_denied")]
    MicrophonePermissionDenied,
    /// System folders (Inbox, Sent, Drafts, Trash, Junk) cannot be deleted.
    #[error("system_folder_protected")]
    SystemFolderProtected { role: MailboxRole },
    /// Opening this attachment directly is refused.
    #[error("dangerous_attachment_blocked")]
    DangerousAttachmentBlocked { reason: AttachmentBlockReason },
    /// The message offers no unsubscribe option this client may use (see the reason).
    #[error("unsubscribe_unavailable")]
    UnsubscribeUnavailable { reason: UnsubscribeBlock },
    /// The new text of a draft without attachments says one is attached (`matched_phrase` as
    /// written, e.g. `gửi kèm`): send again with the acknowledgement, or attach the file.
    #[error("possible_missing_attachment")]
    PossibleMissingAttachment { matched_phrase: String },
    /// An outside agent (MCP) asked for something only the user may do: sending, deleting,
    /// moving, or changing a draft the agent did not write.
    #[error("agent_not_allowed")]
    AgentNotAllowed,
    /// The message, or a message of the conversation, is (or was decrypted from) S/MIME or
    /// OpenPGP mail, and the configured AI provider is a cloud service: nothing was sent to it.
    #[error("encrypted_content_blocked_for_cloud_ai")]
    EncryptedContentBlockedForCloudAi,

    // ---- cryptography -------------------------------------------------------------------
    /// A signature or encryption uses an algorithm below policy (MD5, SHA-1, RSA < 2048).
    #[error("crypto_weak_algorithm")]
    CryptoWeakAlgorithm { algorithm: CryptoAlgorithm },
    /// An OpenPGP encrypted packet lacks a Modification Detection Code.
    #[error("crypto_missing_mdc")]
    CryptoMissingMdc,
    /// The message uses an algorithm or structure this build does not implement.
    #[error("crypto_unsupported")]
    CryptoUnsupported { feature: CryptoFeature },
    /// The message is not encrypted to any key the user holds.
    #[error("crypto_no_decryption_key")]
    CryptoNoDecryptionKey,
    /// Decryption failed: wrong key, corrupted data or a failed integrity check (GCM tag,
    /// CBC padding, OpenPGP MDC). No partial plaintext is released.
    #[error("crypto_decryption_failed")]
    CryptoDecryptionFailed,
    /// Encrypting needs a public key for this recipient that is missing or not yet confirmed.
    #[error("crypto_recipient_key")]
    CryptoRecipientKey { address: String, problem: RecipientKeyProblem },
    /// Signing or encrypting needs the user's own certificate / key, and none is configured.
    #[error("crypto_identity_missing")]
    CryptoIdentityMissing,
    /// A hardware key provider needs the user to reconnect or unlock the token.
    #[error("crypto_token")]
    CryptoToken { issue: KeyTokenIssue },
    /// A certificate, CMS structure or OpenPGP packet could not be decoded.
    #[error("crypto_malformed")]
    CryptoMalformed,

    // ---- generic ------------------------------------------------------------------------
    /// A hard bound protecting against hostile input was exceeded.
    #[error("limit_exceeded")]
    LimitExceeded { limit: LimitKind },
    /// A state-machine step that the rules forbid (e.g. outbox `Sent` → `Pending`).
    #[error("invalid_transition")]
    InvalidTransition { from: String, to: String },
    /// The referenced entity does not exist.
    #[error("not_found")]
    NotFound { entity: EntityKind },
    /// An argument is malformed.
    #[error("invalid_input")]
    InvalidInput { field: InputField },
    /// The engine stopped before the request could complete.
    #[error("engine_shut_down")]
    EngineShutDown,
    /// The AI command-line tool signed in on this machine gave no answer.
    #[error("ai_tool_failed")]
    AiToolFailed { tool: crate::AiCliTool, error: crate::AiCliError },
}

/// Coarse class of a local I/O failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IoKind {
    NotFound,
    PermissionDenied,
    StorageFull,
    Other,
}

impl From<&std::io::Error> for IoKind {
    fn from(e: &std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound,
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => Self::StorageFull,
            _ => Self::Other,
        }
    }
}

impl From<std::io::Error> for ErrorCode {
    fn from(e: std::io::Error) -> Self {
        Self::StorageIo { kind: IoKind::from(&e) }
    }
}

/// Why a TLS session could not be established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsFailureKind {
    InvalidCertificate,
    HandshakeFailed,
    ProtocolDowngradeRefused,
}

/// A wire protocol, for protocol-level error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Imap,
    Smtp,
    Jmap,
    ManageSieve,
    Http,
    OAuth,
    Dns,
    /// An AI provider's API (BYOK cloud or a local model server).
    AiProvider,
}

/// A server capability an operation depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequiredCapability {
    Sieve,
    /// Server-side automatic replies (Sieve `vacation`).
    AutoReply,
    DelayedSend,
    /// Cancelling a server-held submission (JMAP `undoStatus`; SMTP has no cancel).
    CancelSubmission,
    Sharing,
    Identities,
    /// Conditional store (IMAP CONDSTORE `UNCHANGEDSINCE`).
    ConditionalStore,
    Push,
    Starttls,
    /// A SASL mechanism the credentials need (`PLAIN`, `XOAUTH2`).
    AuthMechanism,
    /// An HTTPS client for RFC 8058 one-click unsubscribe (none was wired into the engine).
    OneClickUnsubscribe,
    /// A spelling and grammar checker (`vs-proof-vi`) is not installed or not running.
    SpellChecker,
    /// Uploading attachments as cloud links: the account's server offers no storage, or no
    /// uploader was wired into the engine.
    CloudUpload,
    /// No print service (the OS print spooler adapter) was wired into the engine; exporting
    /// the static print document still works.
    PrintService,
    /// No `VietCalendar` bridge was wired into the engine (the RSVP reply is still sent).
    CalendarBridge,
    /// No launcher for the VietSoft Suite applications was wired into the engine.
    SuiteAppLauncher,
    /// The VietSoft Suite application for this file is not installed.
    SuiteApp { app: crate::SuiteApp },
    /// No attachment file writer (saving with Mark-of-the-Web) was wired into the engine.
    AttachmentWriter,
    /// No AI provider is configured (or it is switched off) for the account, or no AI adapter
    /// was wired into the engine.
    AiAssistant,
    SpeechRecognition,
    TextToSpeech,
}

/// Why an OAuth sign-in failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthFailure {
    /// The redirect's `state` did not match: a possible CSRF / mix-up attack.
    StateMismatch,
    /// The user or the provider refused consent.
    AccessDenied,
    /// The redirect or token response was malformed.
    InvalidResponse,
    /// No redirect arrived in time.
    TimedOut,
}

/// Sanitized failures from Google token refresh or the Gemini API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeminiFailure {
    InvalidGrant,
    InvalidClient,
    RefreshRejected,
    ServiceDisabled,
    InsufficientScope,
    ConsumerInvalid,
    UserProjectDenied,
    BillingDisabled,
    ApiRejected,
}

/// An operating-system service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformService {
    CredentialStore,
    Browser,
    Notifications,
    /// Writing the `Zone.Identifier` stream (Mark-of-the-Web).
    MarkOfTheWeb,
    RandomNumbers,
    /// The OS key store (Windows CNG `NCryptSignHash` / `NCryptDecrypt`).
    KeyStore,
    /// The OS certificate services (CryptoAPI chain building, `PFXImportCertStore`).
    CertificateStore,
    /// `gpg-agent` (Assuan over the `S.gpg-agent` TCP socket).
    GpgAgent,
    /// The print spooler.
    Printing,
    /// Starting a VietSoft Suite application.
    SuiteApp,
    SpeechRecognition,
    TextToSpeech,
    /// Running the local Vietnamese proofing adapter.
    SpellChecker,
}

/// Why an attachment is blocked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttachmentBlockReason {
    /// The (final) extension is on the dangerous list.
    DangerousExtension { extension: String },
    /// A harmless-looking extension hides a dangerous one (`invoice.pdf.exe`).
    DoubleExtension { extension: String },
    /// The content's magic bytes say executable or script-capable (PE, ELF, Mach-O, shebang,
    /// HTML, SVG) whatever the name says.
    ExecutableContent,
    /// An archive holds an entry with a dangerous extension.
    ArchiveContainsExecutable { entry_extension: String },
    /// A password-protected archive (ZIP, RAR, 7z): its content cannot be scanned, a common
    /// way to slip malware past antivirus.
    PasswordProtectedArchive,
    /// An office document carries VBA macros (`vbaProject.bin`) whatever its extension says.
    MacroContent,
    /// The content's magic bytes do not match the extension (a `.pdf` that is not a PDF, a
    /// `.docx` that is not a ZIP package).
    ContentMismatch { extension: String },
}

/// Why unsubscribing from a message is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsubscribeBlock {
    /// No `List-Unsubscribe` header with an `https:` or `mailto:` URI.
    NotOffered,
    /// The message is in Junk or reported as junk: acting on it confirms the address to a spammer.
    InJunk,
    /// The account's server reports `dmarc=fail`: the list headers may be forged.
    DmarcFail,
}

/// Cryptographic algorithms that policy can reject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CryptoAlgorithm {
    Md5,
    Sha1,
    RsaKeyTooShort,
    /// 3DES, RC2, DES, CAST5, IDEA content encryption.
    LegacyCipher,
}

/// A cryptographic feature the message needs and this build lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CryptoFeature {
    /// A digest, signature, key-transport or content-encryption algorithm.
    Algorithm,
    /// A recipient kind other than key transport (key agreement, KEK, password).
    RecipientKind,
    /// A key type the key provider cannot use.
    KeyType,
}

/// Actionable failures from a smart-card or USB-token key provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyTokenIssue {
    DeviceUnavailable,
    PinRequired,
    PinRejected,
    Cancelled,
}

/// What is wrong with a recipient's public key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipientKeyProblem {
    /// No certificate / public key is known for the address.
    Missing,
    /// Only an automatically collected OpenPGP key exists: the user has not confirmed its
    /// fingerprint.
    Unconfirmed,
}

/// Which hostile-input bound was hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitKind {
    MessageSize,
    HtmlSize,
    HtmlDepth,
    ImageSize,
    ImageDimensions,
    RecordSize,
    RuleTimeBudget,
    /// A server response line, literal or document exceeded the codec's bound.
    ServerResponse,
    /// A secret larger than the OS vault accepts (seal it under a master key instead).
    SecretSize,
    /// A file larger than the account's cloud upload limit.
    AttachmentSize,
    /// A calendar object over 1 MiB, more than 50 events or components nested too deep.
    CalendarSize,
    /// An invoice XML file over 2 MiB, or elements nested more than 32 deep.
    EInvoiceSize,
    /// An attachment over 10 MiB, or its text extraction over 500 ms or its decompression
    /// limits.
    TextExtraction,
    /// A proofing request or response larger than the local subprocess protocol allows.
    SpellCheckSize,
}

/// The kind of entity that was not found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Account,
    Mailbox,
    Message,
    Blob,
    PendingOp,
    OutboxItem,
    Draft,
    /// An OpenPGP public key or an S/MIME certificate.
    Key,
    /// A Sieve script on the server.
    SieveScript,
}

/// The argument that was malformed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputField {
    SpeechRate,
    DictationCursor,
    Keyword,
    MessageBytes,
    Address,
    Mailbox,
    Account,
    OutboxItem,
    PendingOp,
    /// A filter rule (condition value, mailbox reference).
    Rule,
    /// Automatic reply settings (empty or oversized text, days of 0, dates, domains).
    AutoReply,
    /// A Quick Step (name, action order) or a Sweep (sender, mode).
    QuickStep,
    /// An attachment whose text cannot be read (malformed, encrypted, password-protected).
    AttachmentText,
    /// An XML file that is not a readable invoice (malformed, a DTD, missing required fields).
    EInvoice,
    /// A URL to open (only `http`/`https` without embedded credentials).
    Url,
    /// An undo-send delay outside 5–30 s, or a send time in the past.
    Schedule,
    /// A draft (no recipient, unknown attachment).
    Draft,
    /// The password of a `.p12` / `.pfx` file does not open it.
    Password,
    /// An account's server settings: host, port, JMAP session URL (HTTPS only), user name.
    Server,
    /// A calendar object (no invitation in the message, malformed iCalendar, no organiser).
    Calendar,
    /// An attachment index that names no file of the message, or a file with no Suite app.
    Attachment,
    /// An AI endpoint: a cloud provider not on `https://`, a local one not on a loopback address,
    /// or a URL with credentials, a query or a fragment.
    AiEndpoint,
    /// An AI model name (empty, too long, or characters outside `A-Z a-z 0-9 . _ - : /`).
    AiModel,
    /// An AI API key: missing for a cloud provider, or refused by it (HTTP 401 / 403).
    AiApiKey,
    /// A language tag for an AI answer.
    AiLanguage,
    /// A reply suggestion to put into a draft (empty or too long).
    AiSuggestion,
    /// A request for "Viết cùng AI" (empty, too long or with control characters), or a selected
    /// part that is no longer in the draft.
    AiRequest,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialises_as_a_tagged_code_with_typed_parameters() {
        let e = ErrorCode::StorageFormatUnsupported { found: 9, supported: 1 };
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json, serde_json::json!({"code": "storage_format_unsupported", "found": 9, "supported": 1}));
        assert_eq!(serde_json::from_value::<ErrorCode>(json).unwrap(), e);
        assert_eq!(e.to_string(), "storage_format_unsupported");
        let blocked = ErrorCode::EncryptedContentBlockedForCloudAi;
        assert_eq!(serde_json::to_value(&blocked).unwrap(), serde_json::json!({"code": "encrypted_content_blocked_for_cloud_ai"}));
        assert_eq!(blocked.to_string(), "encrypted_content_blocked_for_cloud_ai");
    }

    #[test]
    fn unit_codes_and_nested_reasons_round_trip() {
        for e in [
            ErrorCode::SmtpAuthDisabledByTenant,
            ErrorCode::DangerousAttachmentBlocked {
                reason: AttachmentBlockReason::DoubleExtension { extension: "exe".into() },
            },
            ErrorCode::TlsHandshakeFailed { kind: TlsFailureKind::InvalidCertificate },
            ErrorCode::DangerousAttachmentBlocked { reason: AttachmentBlockReason::PasswordProtectedArchive },
            ErrorCode::UnsubscribeUnavailable { reason: UnsubscribeBlock::InJunk },
            ErrorCode::EncryptedContentBlockedForCloudAi,
            ErrorCode::CapabilityMissing { capability: RequiredCapability::AiAssistant },
        ] {
            let json = serde_json::to_string(&e).unwrap();
            assert_eq!(serde_json::from_str::<ErrorCode>(&json).unwrap(), e);
        }
    }
}
