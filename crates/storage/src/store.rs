//! [`FileMailStore`]: the on-disk [`MailStore`].
//!
//! ```text
//! <root>/LOCK                          exclusive process lock
//! <root>/registry.vmlog                account registry (same log format)
//! <root>/accounts/<AccountId>/         one isolated partition per account
//!     mail.vmlog                       mailboxes, messages, id map, pending-ops, outbox, cursors
//!     blobs/<2 hex>/<62 hex>           SHA-256 content (> 1 KiB), write-once
//! ```

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use vietmail_core_types::{AccountId, AccountRecord, EntityKind, ErrorCode, IoKind, MessageId, ServerMessageRef};
use vietmail_ports::{
    BlobRef, CompactStats, MailStore, MailboxRecord, MessageRecord, OutboxItem, Page, PendingOp, StoreMutation,
    SyncCursor, SyncScope,
};

use crate::log::LogFile;
use crate::partition::AccountPartition;

/// Default age below which an unreferenced blob survives compaction (it may belong to a
/// transaction that is about to commit).
const DEFAULT_BLOB_GC_GRACE: Duration = Duration::from_secs(15 * 60);

/// Tuning knobs of the store.
#[derive(Debug, Clone, Copy)]
pub struct StoreOptions {
    pub blob_gc_grace: Duration,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self { blob_gc_grace: DEFAULT_BLOB_GC_GRACE }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "snake_case")]
enum RegistryRecord {
    PutAccount(AccountRecord),
    RemoveAccount(vietmail_core_types::AccountId),
}

struct Registry {
    log: LogFile,
    accounts: BTreeMap<AccountId, AccountRecord>,
}

type SharedPartition = Arc<Mutex<AccountPartition>>;

/// The local, durable, crash-safe mail store.
pub struct FileMailStore {
    root: PathBuf,
    options: StoreOptions,
    registry: Mutex<Registry>,
    partitions: Mutex<HashMap<AccountId, SharedPartition>>,
    /// Held for the store's lifetime: a second process gets `store_locked`.
    _lock: File,
}

impl FileMailStore {
    /// Opens (or creates) the store at `root`.
    ///
    /// # Errors
    /// `store_locked` when another process has it open; storage errors otherwise.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, ErrorCode> {
        Self::open_with(root, StoreOptions::default())
    }

    /// [`FileMailStore::open`] with explicit options.
    ///
    /// # Errors
    /// As [`FileMailStore::open`].
    pub fn open_with(root: impl AsRef<Path>, options: StoreOptions) -> Result<Self, ErrorCode> {
        let root = root.as_ref().to_owned();
        fs::create_dir_all(root.join("accounts"))?;
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(root.join("LOCK"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(ErrorCode::StoreLocked),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }

        let mut accounts = BTreeMap::new();
        let (log, _) = LogFile::open(&root.join("registry.vmlog"), |records: Vec<RegistryRecord>| {
            for r in records {
                match r {
                    RegistryRecord::PutAccount(a) => {
                        accounts.insert(a.id, a);
                    }
                    RegistryRecord::RemoveAccount(id) => {
                        accounts.remove(&id);
                    }
                }
            }
            Ok(())
        })?;

        Ok(Self {
            root,
            options,
            registry: Mutex::new(Registry { log, accounts }),
            partitions: Mutex::new(HashMap::new()),
            _lock: lock,
        })
    }

    /// Bytes of torn tail cut off when the account's log was opened (diagnostics, tests).
    ///
    /// # Errors
    /// `not_found { account }` for an unknown account.
    pub fn recovered_bytes(&self, account: AccountId) -> Result<u64, ErrorCode> {
        self.with_partition(account, |p| Ok(p.recovery.truncated_bytes))
    }

    /// Path of an account's log file (diagnostics, tests).
    #[must_use]
    pub fn account_log_path(&self, account: AccountId) -> PathBuf {
        self.account_dir(account).join("mail.vmlog")
    }

    fn account_dir(&self, account: AccountId) -> PathBuf {
        self.root.join("accounts").join(account.to_string())
    }

    fn partition(&self, account: AccountId) -> Result<SharedPartition, ErrorCode> {
        if !lock(&self.registry)?.accounts.contains_key(&account) {
            return Err(ErrorCode::NotFound { entity: EntityKind::Account });
        }
        let mut map = lock(&self.partitions)?;
        if let Some(p) = map.get(&account) {
            return Ok(Arc::clone(p));
        }
        let p = Arc::new(Mutex::new(AccountPartition::open(&self.account_dir(account))?));
        map.insert(account, Arc::clone(&p));
        Ok(p)
    }

    fn with_partition<R>(
        &self,
        account: AccountId,
        f: impl FnOnce(&mut AccountPartition) -> Result<R, ErrorCode>,
    ) -> Result<R, ErrorCode> {
        let p = self.partition(account)?;
        let mut guard = lock(&p)?;
        f(&mut guard)
    }
}

fn lock<T>(m: &Mutex<T>) -> Result<MutexGuard<'_, T>, ErrorCode> {
    // A poisoned lock means a thread panicked mid-update: refuse rather than trust the state.
    m.lock().map_err(|_| ErrorCode::StorageIo { kind: IoKind::Other })
}

impl MailStore for FileMailStore {
    fn put_account(&self, record: AccountRecord) -> Result<(), ErrorCode> {
        let mut reg = lock(&self.registry)?;
        reg.log.append(&[RegistryRecord::PutAccount(record.clone())])?;
        reg.accounts.insert(record.id, record);
        Ok(())
    }

    fn accounts(&self) -> Result<Vec<AccountRecord>, ErrorCode> {
        Ok(lock(&self.registry)?.accounts.values().cloned().collect())
    }

    fn purge_account(&self, account: AccountId) -> Result<(), ErrorCode> {
        // Close the partition first (Windows cannot delete open files), waiting for any user.
        let open = lock(&self.partitions)?.remove(&account);
        if let Some(p) = open {
            drop(lock(&p)?);
        }
        match fs::remove_dir_all(self.account_dir(account)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            // Keep the registry entry so the purge can be retried.
            Err(e) => return Err(e.into()),
        }
        let mut reg = lock(&self.registry)?;
        if reg.accounts.contains_key(&account) {
            reg.log.append(&[RegistryRecord::RemoveAccount(account)])?;
            reg.accounts.remove(&account);
        }
        Ok(())
    }

    fn apply(&self, account: AccountId, txn: Vec<StoreMutation>) -> Result<(), ErrorCode> {
        self.with_partition(account, |p| p.apply(txn))
    }

    fn mailboxes(&self, account: AccountId) -> Result<Vec<MailboxRecord>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.mailboxes()))
    }

    fn message(&self, account: AccountId, id: MessageId) -> Result<Option<MessageRecord>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.message(id)))
    }

    fn messages_in_mailbox(
        &self,
        account: AccountId,
        mailbox: vietmail_core_types::MailboxId,
        page: Page,
    ) -> Result<Vec<MessageRecord>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.messages_in_mailbox(mailbox, page)))
    }

    fn resolve_server_ref(
        &self,
        account: AccountId,
        server: &ServerMessageRef,
    ) -> Result<Option<MessageId>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.resolve(server)))
    }

    fn server_refs(&self, account: AccountId, message: MessageId) -> Result<Vec<ServerMessageRef>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.server_refs(message)))
    }

    fn put_blob(&self, account: AccountId, bytes: &[u8]) -> Result<BlobRef, ErrorCode> {
        self.with_partition(account, |p| p.blobs.put(bytes))
    }

    fn read_blob(&self, account: AccountId, blob: &BlobRef) -> Result<Vec<u8>, ErrorCode> {
        self.with_partition(account, |p| p.blobs.read(blob))
    }

    fn pending_ops(&self, account: AccountId) -> Result<Vec<PendingOp>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.pending_ops()))
    }

    fn outbox(&self, account: AccountId) -> Result<Vec<OutboxItem>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.outbox()))
    }

    fn sync_cursor(&self, account: AccountId, scope: &SyncScope) -> Result<Option<SyncCursor>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.cursor(scope)))
    }

    fn setting(&self, account: AccountId, key: &str) -> Result<Option<String>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.setting(key)))
    }

    fn settings(&self, account: AccountId, prefix: &str) -> Result<Vec<(String, String)>, ErrorCode> {
        self.with_partition(account, |p| Ok(p.state.settings(prefix)))
    }

    fn compact(&self, account: AccountId) -> Result<CompactStats, ErrorCode> {
        let grace = self.options.blob_gc_grace;
        self.with_partition(account, |p| p.compact(grace))
    }
}
