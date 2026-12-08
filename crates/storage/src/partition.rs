//! One account's isolated data: `accounts/<AccountId>/{mail.vmlog, blobs/}`.

use std::path::Path;
use std::time::Duration;

use vietmail_core_types::ErrorCode;
use vietmail_ports::{CompactStats, StoreMutation};

use crate::blob::BlobStore;
use crate::log::{LogFile, Recovery};
use crate::state::{AccountState, LogRecord};

pub(crate) struct AccountPartition {
    log: LogFile,
    pub(crate) blobs: BlobStore,
    pub(crate) state: AccountState,
    pub(crate) recovery: Recovery,
}

impl AccountPartition {
    pub(crate) fn open(dir: &Path) -> Result<Self, ErrorCode> {
        std::fs::create_dir_all(dir)?;
        let blobs = BlobStore::open(dir.join("blobs"))?;
        let mut state = AccountState::default();
        let (log, recovery) = LogFile::open(&dir.join("mail.vmlog"), |records: Vec<LogRecord>| {
            // A committed transaction that no longer validates means the log is not ours to trust.
            state.apply_records(&records).map(drop).map_err(|_| ErrorCode::StorageCorrupted)
        })?;
        Ok(Self { log, blobs, state, recovery })
    }

    /// Validates and applies in memory, then makes it durable; rolls memory back if the disk
    /// write fails, so memory and disk never disagree.
    pub(crate) fn apply(&mut self, txn: Vec<StoreMutation>) -> Result<(), ErrorCode> {
        if txn.is_empty() {
            return Ok(());
        }
        let records: Vec<LogRecord> = txn.into_iter().map(LogRecord::Mutation).collect();
        let undo = self.state.apply_records(&records)?;
        if let Err(e) = self.log.append(&records) {
            self.state.rollback(undo);
            return Err(e);
        }
        Ok(())
    }

    pub(crate) fn compact(&mut self, blob_grace: Duration) -> Result<CompactStats, ErrorCode> {
        let log_bytes_before = self.log.len();
        let log_bytes_after = self.log.rewrite(&self.state.snapshot())?;
        let blobs_removed = self.blobs.collect_garbage(&self.state.referenced_blobs(), blob_grace)?;
        Ok(CompactStats { log_bytes_before, log_bytes_after, blobs_removed })
    }
}
