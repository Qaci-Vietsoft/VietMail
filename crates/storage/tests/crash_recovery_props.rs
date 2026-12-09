//! Property: whatever byte the power fails at, reopening yields exactly the transactions that
//! were fully committed before that byte, never an error and never a panic.

// Test code: panicking on an unexpected value is the assertion.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::fs::OpenOptions;

use proptest::prelude::*;
use vietmail_core_types::{AccountRecord, EmailAddress, MailboxId, MessageId, ProviderKind, UtcTimestamp};
use vietmail_ports::{MailStore, MailboxRecord, MessageRecord, Page, StoreMutation};
use vietmail_storage::FileMailStore;

fn msg(mailbox: MailboxId, i: i64) -> MessageRecord {
    MessageRecord {
        id: MessageId::new(),
        mailboxes: BTreeSet::from([mailbox]),
        keywords: BTreeSet::new(),
        thread: None,
        server_thread_id: None,
        received_at: UtcTimestamp::from_millis(i),
        sent_at: None,
        subject: format!("thư {i}"),
        from: vec![],
        to: vec![],
        cc: vec![],
        rfc_message_id: None,
        in_reply_to: vec![],
        references: vec![],
        size: 0,
        has_attachment: false,
        encrypted: false,
        bulk: false,
        body: None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    #[test]
    fn truncation_at_any_byte_recovers_the_committed_prefix(txns in 1usize..6, cut_fraction in 0.0f64..1.0) {
        let dir = tempfile::tempdir().unwrap();
        let rec = AccountRecord::new(EmailAddress::new("me@example"), ProviderKind::GenericImap);
        let account = rec.id;
        let inbox = MailboxId::new();
        let mut ends = Vec::new(); // log length after each committed transaction
        let log = {
            let store = FileMailStore::open(dir.path()).unwrap();
            store.put_account(rec).unwrap();
            let mb = MailboxRecord { id: inbox, name: "Inbox".into(), parent: None, role: None, server: None, rights: None };
            store.apply(account, vec![StoreMutation::UpsertMailbox { mailbox: mb }]).unwrap();
            let log = store.account_log_path(account);
            ends.push(std::fs::metadata(&log).unwrap().len());
            for i in 0..txns {
                store.apply(account, vec![StoreMutation::UpsertMessage { message: msg(inbox, i as i64) }]).unwrap();
                ends.push(std::fs::metadata(&log).unwrap().len());
            }
            log
        };
        let total = *ends.last().unwrap();
        let cut = ((total as f64) * cut_fraction) as u64;
        OpenOptions::new().write(true).open(&log).unwrap().set_len(cut).unwrap();

        let store = FileMailStore::open(dir.path()).unwrap();
        let committed = ends.iter().filter(|&&e| e <= cut).count();
        match store.mailboxes(account) {
            Ok(mbs) => {
                prop_assert_eq!(mbs.len(), usize::from(committed >= 1));
                let n = if committed >= 1 {
                    store.messages_in_mailbox(account, inbox, Page { offset: 0, limit: usize::MAX }).unwrap().len()
                } else { 0 };
                prop_assert_eq!(n, committed.saturating_sub(1));
            }
            Err(e) => prop_assert!(false, "recovery must not fail: {e:?}"),
        }
    }
}
