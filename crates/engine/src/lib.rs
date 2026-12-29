//! `vietmail-engine` (layer L4): the Core's engine behind one facade.
//!
//! - [`EngineFacade`]: async [`Command`]/[`Query`] over serde DTOs and a [`DomainEvent`]
//!   stream, served from the engine's own tokio runtime (task 4.1).
//! - Two-way sync with conflict rules, folders, labels, rules, push and search (task 4.2).
//! - Drafts, signatures, templates and the outbox state machine (task 4.3).
//! - Shared mailboxes: mounting, rights, Send-As and the workflow keywords (task 4.4).
//! - S/MIME and OpenPGP: reading (decryption, verification, EFAIL-safe rendering), identities,
//!   recipient keys and signed / encrypted sending (tasks 5.1–5.3).
//! - Conversation lists ([`Query::Threads`]) and search over HTML-only messages.
//! - Triage and protection: pin, archive, one-button spam / phishing report, sender warnings
//!   and safe one-click unsubscribe.
//! - Safe printing: a static print document and page, through the OS print service.
//! - VietSoft Suite: meeting invitations answered by iMIP and handed to `VietCalendar`, and
//!   office attachments opened in their Suite application with Mark-of-the-Web.
//! - The AI assistant (BYOK cloud or a local model): thread summaries, translation, draft
//!   rewriting and smart replies, from sanitised text only, never decrypted mail for a cloud
//!   provider, and never sending anything (tasks 4.4, 5.2).
//!
//! Every outside dependency is a port ([`vietmail_ports`]); the composition root builds the
//! store, the secret vault and each account's [`vietmail_ports::MailBackend`] and hands them
//! over through [`EngineDeps`] and [`EngineFacade::attach_account`].
#![forbid(unsafe_code)]

mod accounts;
mod ai;
mod api;
mod compose;
mod core;
mod crypto;
mod facade;
mod folders;
mod forwarding;
mod receipts;
mod triage;
mod messages;
mod outbox;
mod print;
mod protection;
mod remote_images;
mod search;
mod shared;
mod snooze;
mod speech;
mod suite;
mod sync;
mod threads;

pub use api::{
    AccountStatus, AiApiKey, AccountView, AttachmentView, CalendarReply, CalendarSync, CloudLink, Command, CommandResult, Conflict,
    DomainEvent, Draft, DraftAttachment, DraftContent, DraftKind, DraftOrigin, EInvoiceCertificateCheck, EInvoiceCertificateChecks, EInvoiceCertificateStatus, EInvoiceView, EngineError, InvitationApproval,
    BodyPart, InvitationView, MailboxView, MessageView, SnoozedView, OriginAction, Pkcs12Password, Query, QueryResult, ReadReceiptReport,
    ReadReceiptRequest, RemoteImagesMode, RemoteImagesStatus, RemoteImagesView, ReportFormat, ReportKind,
    ReviewResolution, SecureProtocol, SecurityOptions, SecurityPolicy, SendSchedule, SignatureBlock, SignatureView, SmimeCandidate,
    Signatures, SyncReport, TemplateFieldInfo, TemplateInfo, ThreadSort, ThreadView, UnsubscribeOption,
};
pub use core::{EngineConfig, EngineDeps};
pub use crypto::{CryptoDeps, SmimeDeps};
pub use facade::EngineFacade;
pub use speech::insert_dictation;
