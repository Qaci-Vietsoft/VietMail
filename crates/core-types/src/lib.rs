//! `vietmail-core-types` (layer L0): value types shared by every VietMail layer.
//!
//! Everything here is plain data with `serde` support so that a frontend (CLI, egui, a future
//! unified UI over IPC) can consume it unchanged. Nothing here performs I/O, and nothing here
//! carries user-facing (localised) text: errors are [`ErrorCode`] values the frontend translates.
#![forbid(unsafe_code)]

mod account;
mod ai;
mod address;
mod calendar;
mod capabilities;
mod display;
mod einvoice;
mod error;
mod filename;
mod ids;
mod keyword;
mod mailbox;
mod outbox;
mod print;
mod server_ids;
mod signature;
mod speech;
mod time;
mod warning;

pub use account::{AccountRecord, ProviderKind, SharedOrigin};
pub use ai::{
    AI_DATA_BEGIN, AI_DATA_END, AiAudience, AiCliError, AiCliTool, AiComposeAssist, AiComposeMode, AiLanguage,
    AiProviderConfig, AiProviderKind, AiRewrite, AiRewriteRequest, AiSmartReplies, AiSmartReplyRequest, AiSummary,
    AiSummaryRequest, AiTone, AiTranslation, AiTranslationRequest, MAX_AI_REQUEST_CHARS, MAX_SMART_REPLIES,
    check_ai_endpoint, is_loopback_host,
};
pub use address::EmailAddress;
pub use calendar::{
    Attendee, Calendar, CalendarEvent, CalendarTime, ItipMethod, PartStat, RsvpResponse, SuiteApp, suite_app_for,
};
pub use capabilities::{AccountCapabilities, DelayedSendCapability, LabelModel, PushMode};
pub use display::{DisplayBlock, ImageBlock, ImageSource, ImageState, Inline, ListItem, TextStyle};
pub use error::{
    AttachmentBlockReason, CryptoAlgorithm, CryptoFeature, EntityKind, ErrorCode, InputField, IoKind, KeyTokenIssue, LimitKind,
    GeminiFailure, OAuthFailure, PlatformService, Protocol, RecipientKeyProblem, RequiredCapability, TlsFailureKind,
    UnsubscribeBlock,
};
pub use einvoice::{EInvoiceParty, EInvoiceSignatures, EInvoiceSummary};
pub use filename::{DANGEROUS_EXTENSIONS, SafeFileName, dangerous_extension};
pub use ids::{AccountId, DraftId, IdParseError, MailboxId, MessageId, OutboxItemId, PendingOpId, RuleId, ThreadId};
pub use keyword::{Keyword, StatusWorkflowConfig};
pub use mailbox::MailboxRole;
pub use outbox::{OutboxRemoval, OutboxState};
pub use print::PrintDocument;
pub use server_ids::{GmailMsgId, JmapEmailId, ServerMailboxRef, ServerMessageRef};
pub use signature::{SignatureCoverage, SignatureReport, SignatureStatus, UnverifiableReason};
pub use speech::{
    DictationChunk, DictationEvent, DictationTarget, ImmersiveReaderConfig, ImmersiveReaderDocument, ReadAloudStatus,
    SpeechLocale, SpeechRate,
};
pub use time::{CivilDateTime, UtcTimestamp, days_in_month};
pub use warning::{AuthWarning, ForwardingAlert, ForwardingSource, PhishingWarning};
