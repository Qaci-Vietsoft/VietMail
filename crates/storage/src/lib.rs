//! `vietmail-storage` (layer L3): the on-disk [`vietmail_ports::MailStore`].
//!
//! - **Versioned append-only log** per account: magic + `format_version` header, one commit
//!   frame with CRC32 per transaction, `fsync` before a transaction is acknowledged. On open,
//!   committed transactions are replayed and a torn or corrupt tail is cut off, so a crash never
//!   leaves a half-applied transaction.
//! - **SHA-256 content-addressed blobs** for anything larger than 1 KiB (bodies, attachments,
//!   outbox MIME), written temp → fsync → rename and verified on every read.
//! - **Durable `pending-ops` and `outbox`** tables in the same log, so offline actions and
//!   queued mail survive restarts.
//! - **Isolation**: one partition per account; purging an account deletes its directory.
//! - **Compaction** rewrites a log as one snapshot transaction and drops unreferenced blobs.
#![forbid(unsafe_code)]

mod blob;
mod frame;
mod log;
mod partition;
mod state;
mod store;

pub use store::{FileMailStore, StoreOptions};
