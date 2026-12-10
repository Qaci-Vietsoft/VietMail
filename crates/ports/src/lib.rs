//! `vietmail-ports` (layer L0): the boundary traits of the Core (Ports & Adapters).
//!
//! Every dependency on the operating system, the disk or the network is expressed here as a
//! trait. Adapters implement them in higher layers (`storage`, `net` at L3; `platform-win` at L5)
//! and are wired together only at the composition root (`apps/vietmail-cli`).
//!
//! Only the network ports, [`MailBackend`], [`UnsubscribeClient`], [`CloudAttachmentUploader`] and [`AiProvider`], are asynchronous (the
//! engine holds `Arc<dyn MailBackend>` for accounts of different kinds). Every other port is
//! synchronous and `Send + Sync`: the engine runs them on a blocking thread, which keeps
//! adapters free of any async runtime.
#![forbid(unsafe_code)]

mod ai;
mod backend;
mod compose;
mod crypto;
mod secrets;
mod speech;
mod store;
mod system;
mod web;

pub use ai::{AiConnection, AiProvider};
pub use backend::{
    ChangeSet, ChangesOutcome, ChangesRequest, ConcurrencyGuard, MailBackend, MailboxRights, OpOutcome, PushSignal,
    RemoteIdentity, RemoteMailbox, RemoteMessage, RemoteOp, RemoteSharedAccount, SearchCriterion, SearchPage,
    ServerSearch, SieveScriptText, SubmitError, SubmitOutcome, SubmitPhase, SubmitRequest,
};
pub use compose::{
    AttachmentTextExtractor, CloudAttachmentUploader, CloudFile, LOCALE_VI_VN, SharedLink, SpellChecker, SpellDiagnostic,
    SpellTier, TextSource, TextSpan,
};
pub use crypto::{
    CertChainVerifier, CertMetadata, ChainFailure, ChainVerdict, KeyEncryptionAlgorithm, KeyHandle, KeyInfo,
    KeyProvider, RevocationMode, SignatureAlgorithm,
};
pub use secrets::{SecretBytes, SecretKey, SecretKind, SecretStore, SecretString};
pub use speech::SpeechEngine;
pub use store::{
    BlobHash, BlobRef, CompactStats, INLINE_BLOB_MAX, MailStore, MailboxRecord, MessageRecord, OutboxItem, Page,
    PendingOp, PendingOpKind, StoreMutation, SyncCursor, SyncScope,
};
pub use system::{
    AttachmentFileWriter, BrowserLauncher, CalendarAction, CalendarBridge, CalendarHandoff, Clock, Notification,
    NotificationKind, Notifier, PrintService, SuiteAppLauncher, SystemClock,
};
pub use web::UnsubscribeClient;
