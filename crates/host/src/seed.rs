//! Test support (feature `test-support`): a data directory with an offline account and its mail,
//! written straight into the store, so the CLI and the MCP gateway can be exercised end to end
//! on the real engine and store without a server.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Mutex;

use vietmail_core_types::{
    AccountId, AccountRecord, EmailAddress, ErrorCode, MailboxId, MailboxRole, MessageId, ProviderKind,
    ServerMailboxRef, UtcTimestamp,
};
use vietmail_ports::{MailStore, MailboxRecord, MessageRecord, SecretBytes, SecretKey, SecretStore, StoreMutation};
use zeroize::Zeroizing;
use vietmail_storage::FileMailStore;

/// An open store being filled; drop it before [`crate::Host::open`].
pub struct Seed {
    store: FileMailStore,
}

/// One message to store.
pub struct SeedMessage<'a> {
    pub from: &'a str,
    pub subject: &'a str,
    pub received_at: UtcTimestamp,
    /// The raw RFC 5322 message.
    pub raw: &'a [u8],
}

impl Seed {
    /// # Errors
    /// Storage errors.
    pub fn open(data_dir: &Path) -> Result<Self, ErrorCode> {
        Ok(Self { store: FileMailStore::open(data_dir)? })
    }

    /// An IMAP account with Inbox, Drafts, Sent, Junk and Trash; returns it and its Inbox.
    ///
    /// # Errors
    /// Storage errors.
    pub fn account(&self, address: &str) -> Result<(AccountId, MailboxId), ErrorCode> {
        let record = AccountRecord::new(EmailAddress::new(address), ProviderKind::GenericImap);
        let account = record.id;
        self.store.put_account(record)?;
        let mut inbox = None;
        let mut txn = Vec::new();
        for (role, name) in [
            (MailboxRole::Inbox, "INBOX"),
            (MailboxRole::Drafts, "Drafts"),
            (MailboxRole::Sent, "Sent"),
            (MailboxRole::Junk, "Junk"),
            (MailboxRole::Trash, "Trash"),
        ] {
            let id = MailboxId::new();
            if role == MailboxRole::Inbox {
                inbox = Some(id);
            }
            txn.push(StoreMutation::UpsertMailbox {
                mailbox: MailboxRecord {
                    id,
                    name: name.into(),
                    parent: None,
                    role: Some(role),
                    server: Some(ServerMailboxRef::Imap { name: name.into(), delimiter: Some('/') }),
                    rights: None,
                },
            });
        }
        self.store.apply(account, txn)?;
        Ok((account, inbox.ok_or(ErrorCode::StorageCorrupted)?))
    }

    /// Stores a message with its body.
    ///
    /// # Errors
    /// Storage errors.
    pub fn message(&self, account: AccountId, mailbox: MailboxId, m: &SeedMessage<'_>) -> Result<MessageId, ErrorCode> {
        let body = self.store.put_blob(account, m.raw)?;
        let id = MessageId::new();
        let record = MessageRecord {
            id,
            mailboxes: BTreeSet::from([mailbox]),
            keywords: BTreeSet::new(),
            thread: None,
            server_thread_id: None,
            received_at: m.received_at,
            sent_at: Some(m.received_at),
            subject: m.subject.into(),
            from: vec![EmailAddress::new(m.from)],
            to: Vec::new(),
            cc: Vec::new(),
            rfc_message_id: None,
            in_reply_to: Vec::new(),
            references: Vec::new(),
            size: u64::try_from(m.raw.len()).unwrap_or(u64::MAX),
            has_attachment: false,
            encrypted: false,
            body: Some(body),
        };
        self.store.apply(account, vec![StoreMutation::UpsertMessage { message: record }])?;
        Ok(id)
    }
}

/// A secret store in memory (never the real OS vault in tests).
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<SecretKey, Vec<u8>>>);

impl MemorySecrets {
    /// Every stored secret, for assertions.
    #[must_use]
    pub fn all(&self) -> Vec<Vec<u8>> {
        self.0.lock().map(|m| m.values().cloned().collect()).unwrap_or_default()
    }
}

impl SecretStore for MemorySecrets {
    fn max_secret_len(&self) -> usize {
        2560
    }
    fn put(&self, key: &SecretKey, secret: &[u8]) -> Result<(), ErrorCode> {
        self.0.lock().map_err(|_| ErrorCode::StorageCorrupted)?.insert(*key, secret.to_vec());
        Ok(())
    }
    fn get(&self, key: &SecretKey) -> Result<Option<SecretBytes>, ErrorCode> {
        Ok(self.0.lock().map_err(|_| ErrorCode::StorageCorrupted)?.get(key).map(|v| Zeroizing::new(v.clone())))
    }
    fn delete(&self, key: &SecretKey) -> Result<(), ErrorCode> {
        self.0.lock().map_err(|_| ErrorCode::StorageCorrupted)?.remove(key);
        Ok(())
    }
    fn delete_all_for(&self, account: AccountId) -> Result<(), ErrorCode> {
        self.0.lock().map_err(|_| ErrorCode::StorageCorrupted)?.retain(|k, _| k.account != account);
        Ok(())
    }
}
