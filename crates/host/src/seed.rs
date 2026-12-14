//! Seeding (feature `seed`): a data directory with an offline account and its mail, written
//! straight into the store, so the CLI and the MCP gateway can be exercised end to end on the
//! real engine and store without a server, and the desktop demo opens on a sample mailbox.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use vietmail_core_types::{
    AccountId, AccountRecord, EmailAddress, ErrorCode, Keyword, MailboxId, MailboxRole, MessageId, ProviderKind,
    ServerMailboxRef, UtcTimestamp,
};
use vietmail_mime_codec::{Attachment, Body, OutgoingMessage, ParseLimits, build, parse};
use vietmail_ports::{MailStore, MailboxRecord, MessageRecord, SecretBytes, SecretKey, SecretStore, StoreMutation};
use zeroize::Zeroizing;
use vietmail_storage::FileMailStore;

/// A store being filled: opened on its own ([`Seed::open`], dropped before [`crate::Host::open`])
/// or the running host's own ([`crate::Host::seed`]).
pub struct Seed {
    store: Arc<FileMailStore>,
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

/// The offline fixture IDs to use with the engine's message commands and queries.
pub struct DemoMailbox {
    pub account: AccountId,
    pub inbox: MailboxId,
    pub invoice: MessageId,
    pub read_receipt: MessageId,
}

const DEMO_ADDRESS: &str = "an@vietmail.example";
const DEMO_DATE: UtcTimestamp = UtcTimestamp::from_unix_seconds(1_796_688_000);
const INVOICE_SENDER: &str = "hoadon@vietsoft-demo.example";
const RECEIPT_SENDER: &str = "hopdong@vietsoft-demo.example";
const INVOICE_SUBJECT: &str = "Hóa đơn tháng 12";
const RECEIPT_SUBJECT: &str = "Xác nhận đã nhận hợp đồng";

const INVOICE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<HDon><DLHDon Id="hoa-don-0001234">
  <TTChung><PBan>2.1.0</PBan><THDon>Hóa đơn giá trị gia tăng</THDon><KHMSHDon>1</KHMSHDon><KHHDon>C26TAA</KHHDon><SHDon>0001234</SHDon><NLap>2026-12-08</NLap><DVTTe>VND</DVTTe><HTTToan>CK</HTTToan></TTChung>
  <NDHDon>
    <NBan><Ten>Công ty TNHH Phần mềm Minh Hà</Ten><MST>0101234567</MST></NBan>
    <NMua><Ten>Công ty CP Dịch vụ An Phú</Ten><MST>0309876543</MST></NMua>
    <DSHHDVu><HHDVu><TChat>1</TChat><STT>1</STT><THHDVu>Bảo trì phần mềm tháng 12</THHDVu><DVTinh>Tháng</DVTinh><SLuong>1</SLuong><DGia>10000000</DGia><ThTien>10000000</ThTien><TSuat>10%</TSuat></HHDVu></DSHHDVu>
    <TToan><TgTCThue>10000000</TgTCThue><TgTThue>1000000</TgTThue><TgTTTBSo>11000000</TgTTTBSo><TgTTTBChu>Mười một triệu đồng</TgTTTBChu></TToan>
  </NDHDon>
</DLHDon></HDon>"#;

fn demo_message(from: &str, recipient: &str, subject: &str, message_id: &str, text: &str) -> OutgoingMessage {
    OutgoingMessage {
        from: EmailAddress::new(from),
        to: vec![EmailAddress::new(recipient)],
        cc: Vec::new(),
        reply_to: Vec::new(),
        subject: subject.into(),
        message_id: message_id.into(),
        date: DEMO_DATE,
        in_reply_to: None,
        references: Vec::new(),
        body: Body::Plain { text: text.into() },
        inline_images: Vec::new(),
        attachments: Vec::new(),
        forwarded_message: None,
        calendar: None,
        disposition_notification_to: None,
        disposition_report: None,
    }
}

/// Builds a Vietnamese message with a sample e-invoice XML attachment.
///
/// # Errors
/// `invalid_input` if the recipient cannot be encoded as a mail address.
pub fn demo_invoice_message(recipient: &str) -> Result<Vec<u8>, ErrorCode> {
    let mut message = demo_message(INVOICE_SENDER, recipient, INVOICE_SUBJECT, "invoice-0001234@vietsoft-demo.example", "Kính gửi quý khách hóa đơn bảo trì phần mềm tháng 12.");
    message.attachments.push(Attachment {
        filename: "HD_0001234.xml".into(),
        content_type: "application/xml".into(),
        data: INVOICE_XML.as_bytes().to_vec(),
    });
    build(&message)
}

/// Builds a Vietnamese message that requests a read receipt for the sender.
///
/// # Errors
/// `invalid_input` if the recipient cannot be encoded as a mail address.
pub fn demo_read_receipt_message(recipient: &str) -> Result<Vec<u8>, ErrorCode> {
    let mut message = demo_message(RECEIPT_SENDER, recipient, RECEIPT_SUBJECT, "receipt-contract@vietsoft-demo.example", "Xin anh xác nhận đã nhận được thư về hợp đồng bảo trì.");
    message.disposition_notification_to = Some(message.from.clone());
    build(&message)
}

impl Seed {
    /// # Errors
    /// Storage errors.
    pub fn open(data_dir: &Path) -> Result<Self, ErrorCode> {
        Ok(Self { store: Arc::new(FileMailStore::open(data_dir)?) })
    }

    /// Fills `store`, which a running host already holds.
    pub(crate) const fn shared(store: Arc<FileMailStore>) -> Self {
        Self { store }
    }

    /// Whether the store already holds an account (a seeded or a real one).
    ///
    /// # Errors
    /// Storage errors.
    pub fn has_accounts(&self) -> Result<bool, ErrorCode> {
        Ok(!self.store.accounts()?.is_empty())
    }

    /// Seeds the demo mailbox in an empty store. Returns `None` if an account already exists.
    ///
    /// # Errors
    /// Storage or MIME encoding errors.
    pub fn demo_mailbox(&self) -> Result<Option<DemoMailbox>, ErrorCode> {
        if self.has_accounts()? {
            return Ok(None);
        }
        let invoice = demo_invoice_message(DEMO_ADDRESS)?;
        let receipt = demo_read_receipt_message(DEMO_ADDRESS)?;
        let (account, inbox) = self.account(DEMO_ADDRESS)?;
        let result = (|| {
            let invoice = self.message(account, inbox, &SeedMessage {
                from: INVOICE_SENDER, subject: INVOICE_SUBJECT, received_at: DEMO_DATE, raw: &invoice, keywords: &[],
            })?;
            let read_receipt = self.message(account, inbox, &SeedMessage {
                from: RECEIPT_SENDER, subject: RECEIPT_SUBJECT, received_at: DEMO_DATE, raw: &receipt, keywords: &[],
            })?;
            Ok(Some(DemoMailbox { account, inbox, invoice, read_receipt }))
        })();
        if result.is_err() {
            self.store.purge_account(account)?;
        }
        result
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
        if let Err(error) = self.store.apply(account, txn) {
            self.store.purge_account(account)?;
            return Err(error);
        }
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
