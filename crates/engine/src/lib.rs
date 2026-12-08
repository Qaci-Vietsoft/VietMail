//! `vietmail-engine` (layer L4): the Core's engine behind one facade.
//!
//! - [`EngineFacade`]: async [`Command`]/[`Query`] over serde DTOs and a [`DomainEvent`]
//!   stream, served from the engine's own tokio runtime (task 4.1).
//! - Two-way sync with conflict rules, folders, labels, rules, push and search (task 4.2).
//! - Drafts, signatures, templates and the outbox state machine (task 4.3).
//! - Shared mailboxes: mounting, rights, Send-As and the workflow keywords (task 4.4).
//!
//! Every outside dependency is a port ([`vietmail_ports`]); the composition root builds the
//! store, the secret vault and each account's [`vietmail_ports::MailBackend`] and hands them
//! over through [`EngineDeps`] and [`EngineFacade::attach_account`].
#![forbid(unsafe_code)]

mod accounts;
mod api;
mod compose;
mod core;
mod facade;
mod folders;
mod messages;
mod outbox;
mod search;
mod shared;
mod sync;

pub use api::{
    AccountStatus, AccountView, Command, CommandResult, Conflict, DomainEvent, Draft, DraftAttachment, DraftContent,
    DraftKind, DraftOrigin, EngineError, MailboxView, OriginAction, Query, QueryResult, ReviewResolution,
    SendSchedule, SignatureBlock, Signatures, SyncReport,
};
pub use core::{EngineConfig, EngineDeps};
pub use facade::EngineFacade;
