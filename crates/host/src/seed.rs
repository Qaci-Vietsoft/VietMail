//! Seeding (feature `seed`): a data directory with an offline account and its mail, written
//! straight into the store, so the CLI and the MCP gateway can be exercised end to end on the
//! real engine and store without a server, and the desktop demo opens on a sample mailbox.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Mutex;

use vietmail_core_types::{
    AccountId, AccountRecord, EmailAddress, ErrorCode, Keyword, MailboxId, MailboxRole, MessageId, ProviderKind,
    ServerMailboxRef, UtcTimestamp,
};
use vietmail_mime_codec::{ParseLimits, parse};
use vietmail_ports::{MailStore, MailboxRecord, MessageRecord, SecretBytes, SecretKey, SecretStore, StoreMutation};
use zeroize::Zeroizing;
use vietmail_storage::FileMailStore;

/// An open store being filled; drop it before [`crate::Host::open`].
pub struct Seed {
    store: FileMailStore,
}

/// One message to store. The envelope (sender, recipients, subject, date, threading ids,
/// attachments) is read from `raw`; `from` and `subject` are used only where `raw` has none.
pub struct SeedMessage<'a> {
    pub from: &'a str,
    pub subject: &'a str,
    pub received_at: UtcTimestamp,
    /// The raw RFC 5322 message.
    pub raw: &'a [u8],
    /// `$seen`, `$flagged`, `vm-pinned`, …
    pub keywords: &'a [&'a str],
}

impl Seed {
    /// # Errors
    /// Storage errors.
    pub fn open(data_dir: &Path) -> Result<Self, ErrorCode> {
        Ok(Self { store: FileMailStore::open(data_dir)? })
    }

    /// Whether the store already holds an account (a seeded or a real one).
    ///
    /// # Errors
    /// Storage errors.
    pub fn has_accounts(&self) -> Result<bool, ErrorCode> {
        Ok(!self.store.accounts()?.is_empty())
    }

    /// An IMAP account with Inbox, Drafts, Sent, Junk, Trash and Archive; returns it and its Inbox.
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
            (MailboxRole::Archive, "Archive"),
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

    /// The account's folder with `role`.
    ///
    /// # Errors
    /// Storage errors; `storage_corrupted` when the account has no such folder.
    pub fn mailbox(&self, account: AccountId, role: MailboxRole) -> Result<MailboxId, ErrorCode> {
        self.store
            .mailboxes(account)?
            .into_iter()
            .find(|m| m.role == Some(role))
            .map(|m| m.id)
            .ok_or(ErrorCode::StorageCorrupted)
    }

    /// Stores a message with its body.
    ///
    /// # Errors
    /// Storage errors; `invalid_input` for a keyword that is not one.
    pub fn message(&self, account: AccountId, mailbox: MailboxId, m: &SeedMessage<'_>) -> Result<MessageId, ErrorCode> {
        let body = self.store.put_blob(account, m.raw)?;
        let keywords = m.keywords.iter().map(|k| Keyword::new(k)).collect::<Result<BTreeSet<_>, _>>()?;
        // Hostile or partial mail still seeds: the given sender and subject stand in.
        let parsed = parse(m.raw, &ParseLimits::default()).ok();
        let id = MessageId::new();
        let record = MessageRecord {
            id,
            mailboxes: BTreeSet::from([mailbox]),
            keywords,
            thread: None,
            server_thread_id: None,
            received_at: m.received_at,
            sent_at: parsed.as_ref().and_then(|p| p.date).or(Some(m.received_at)),
            subject: parsed.as_ref().and_then(|p| p.subject.clone()).unwrap_or_else(|| m.subject.into()),
            from: parsed.as_ref().map(|p| p.from.clone()).filter(|f| !f.is_empty()).unwrap_or_else(|| vec![EmailAddress::new(m.from)]),
            to: parsed.as_ref().map(|p| p.to.clone()).unwrap_or_default(),
            cc: parsed.as_ref().map(|p| p.cc.clone()).unwrap_or_default(),
            rfc_message_id: parsed.as_ref().and_then(|p| p.message_id.clone()),
            in_reply_to: parsed.as_ref().map(|p| p.in_reply_to.clone()).unwrap_or_default(),
            references: parsed.as_ref().map(|p| p.references.clone()).unwrap_or_default(),
            size: u64::try_from(m.raw.len()).unwrap_or(u64::MAX),
            has_attachment: parsed.as_ref().is_some_and(|p| p.attachments.iter().any(|a| !a.inline)),
            encrypted: false,
            bulk: vietmail_mime_codec::is_bulk(m.raw),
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
