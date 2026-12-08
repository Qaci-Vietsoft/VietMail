//! One append-only log file: recovery on open, durable appends, atomic rewrite (compaction).

use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use vietmail_core_types::{ErrorCode, IoKind};

use crate::frame::{self, HEADER_LEN, HeaderState};

/// What recovery found when the log was opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Recovery {
    pub transactions: u64,
    /// Bytes of a torn / corrupt tail that were cut off.
    pub truncated_bytes: u64,
}

pub(crate) struct LogFile {
    path: PathBuf,
    /// `None` only transiently while the file is being replaced.
    file: Option<File>,
    len: u64,
    next_seq: u64,
    /// Set when a failed append could not be rolled back on disk: further writes are refused
    /// until the store is reopened (which recovers from the last commit).
    poisoned: bool,
}

impl LogFile {
    /// Opens (or creates) the log, replays every committed transaction through `apply_txn`, and
    /// cuts off any torn tail so new appends follow the last valid commit.
    pub(crate) fn open<T: DeserializeOwned>(
        path: &Path,
        mut apply_txn: impl FnMut(Vec<T>) -> Result<(), ErrorCode>,
    ) -> Result<(Self, Recovery), ErrorCode> {
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let disk_len = file.metadata()?.len();

        let mut prefix = Vec::with_capacity(HEADER_LEN);
        (&mut file).take(HEADER_LEN as u64).read_to_end(&mut prefix)?;
        if frame::check_header(&prefix)? == HeaderState::Uninitialised {
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&frame::header())?;
            file.sync_all()?;
            let log =
                Self { path: path.to_owned(), file: Some(file), len: HEADER_LEN as u64, next_seq: 1, poisoned: false };
            return Ok((log, Recovery::default()));
        }

        let mut transactions = 0u64;
        let outcome = {
            let mut reader = BufReader::new(&mut file);
            frame::scan(&mut reader, |payloads| {
                let records = payloads
                    .iter()
                    .map(|p| serde_json::from_slice::<T>(p))
                    .collect::<Result<Vec<T>, _>>()
                    // A record whose checksum matched but that cannot be decoded is not a torn
                    // write: refuse to open rather than silently drop committed data.
                    .map_err(|_| ErrorCode::StorageCorrupted)?;
                transactions += 1;
                apply_txn(records)
            })?
        };

        let valid_len = HEADER_LEN as u64 + outcome.valid_body_len;
        let truncated_bytes = disk_len.saturating_sub(valid_len);
        if truncated_bytes > 0 {
            file.set_len(valid_len)?;
            file.sync_all()?;
        }
        let log = Self {
            path: path.to_owned(),
            file: Some(file),
            len: valid_len,
            next_seq: outcome.last_seq.saturating_add(1),
            poisoned: false,
        };
        Ok((log, Recovery { transactions, truncated_bytes }))
    }

    /// Appends one transaction and makes it durable (`fsync`) before returning.
    pub(crate) fn append<T: Serialize>(&mut self, records: &[T]) -> Result<(), ErrorCode> {
        if self.poisoned {
            return Err(ErrorCode::StorageIo { kind: IoKind::Other });
        }
        let payloads = encode_records(records)?;
        let bytes = frame::encode_txn(self.next_seq, &payloads)?;
        let start = self.len;
        let file = self.file.as_mut().ok_or(ErrorCode::StorageIo { kind: IoKind::Other })?;
        let written =
            file.seek(SeekFrom::Start(start)).and_then(|_| file.write_all(&bytes)).and_then(|()| file.sync_data());
        if let Err(e) = written {
            // Cut the partial transaction off so later appends are not hidden behind it.
            if file.set_len(start).and_then(|()| file.sync_all()).is_err() {
                self.poisoned = true;
            }
            return Err(e.into());
        }
        self.len = start + bytes.len() as u64;
        self.next_seq = self.next_seq.saturating_add(1);
        Ok(())
    }

    /// Atomically replaces the whole log with one transaction holding `snapshot`
    /// (write temp → fsync → rename over). Returns the new length.
    pub(crate) fn rewrite<T: Serialize>(&mut self, snapshot: &[T]) -> Result<u64, ErrorCode> {
        let tmp = self.path.with_extension("vmlog.tmp");
        let mut bytes = frame::header().to_vec();
        if !snapshot.is_empty() {
            bytes.extend(frame::encode_txn(1, &encode_records(snapshot)?)?);
        }
        {
            let mut out = File::create(&tmp)?;
            out.write_all(&bytes)?;
            out.sync_all()?;
        }
        // Close our handle before replacing the file (Windows).
        self.file = None;
        let renamed = fs::rename(&tmp, &self.path);
        let reopened = OpenOptions::new().read(true).write(true).open(&self.path);
        match (renamed, reopened) {
            (Ok(()), Ok(file)) => {
                self.file = Some(file);
                self.len = bytes.len() as u64;
                self.next_seq = if snapshot.is_empty() { 1 } else { 2 };
                Ok(self.len)
            }
            (Err(e), Ok(file)) => {
                // The old log is untouched: keep using it.
                self.file = Some(file);
                let _ = fs::remove_file(&tmp);
                Err(e.into())
            }
            (_, Err(e)) => {
                self.poisoned = true;
                Err(e.into())
            }
        }
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }
}

fn encode_records<T: Serialize>(records: &[T]) -> Result<Vec<Vec<u8>>, ErrorCode> {
    records.iter().map(|r| serde_json::to_vec(r).map_err(|_| ErrorCode::StorageCorrupted)).collect()
}
