//! email-messaging › Offline Storage with Versioned Append-Only Log and SHA-256 Blobs,
//! plus the durable parts of the outbox state machine and the id map.

// Test code: panicking on an unexpected value is the assertion.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::path::Path;
use std::time::Duration;

use vietmail_core_types::{
    AccountId, AccountRecord, DraftId, EmailAddress, ErrorCode, GmailMsgId, Keyword, MailboxId, MailboxRole, MessageId,
    OutboxItemId, OutboxRemoval, OutboxState, PendingOpId, ProviderKind, ServerMessageRef, UtcTimestamp,
};
use vietmail_ports::{
    BlobRef, MailStore, MailboxRecord, MessageRecord, OutboxItem, Page, PendingOp, PendingOpKind, StoreMutation,
    SyncCursor, SyncScope,
};
use vietmail_storage::{FileMailStore, StoreOptions};

const ALL: Page = Page { offset: 0, limit: usize::MAX };

fn t(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

struct Fixture {
    account: AccountId,
    inbox: MailboxId,
    drafts: MailboxId,
}

fn setup(store: &FileMailStore) -> Fixture {
    let rec = AccountRecord::new(EmailAddress::new("me@company.example"), ProviderKind::Stalwart);
    let account = rec.id;
    store.put_account(rec).unwrap();
    let inbox = MailboxId::new();
    let drafts = MailboxId::new();
    store
        .apply(
            account,
            vec![
                StoreMutation::UpsertMailbox { mailbox: mailbox(inbox, "Inbox", Some(MailboxRole::Inbox)) },
                StoreMutation::UpsertMailbox { mailbox: mailbox(drafts, "Drafts", Some(MailboxRole::Drafts)) },
            ],
        )
        .unwrap();
    Fixture { account, inbox, drafts }
}

fn mailbox(id: MailboxId, name: &str, role: Option<MailboxRole>) -> MailboxRecord {
    MailboxRecord { id, name: name.into(), parent: None, role, server: None, rights: None }
}

fn message(mailbox: MailboxId, received: i64, body: Option<BlobRef>) -> MessageRecord {
    MessageRecord {
        id: MessageId::new(),
        mailboxes: BTreeSet::from([mailbox]),
        keywords: BTreeSet::new(),
        thread: None,
        server_thread_id: None,
        received_at: t(received),
        sent_at: None,
        subject: "Đơn hàng tháng 12".into(),
        from: vec![EmailAddress::new("ketoan@company.example")],
        to: vec![EmailAddress::new("me@company.example")],
        cc: vec![],
        rfc_message_id: Some(format!("{received}@example")),
        in_reply_to: vec![],
        references: vec![],
        size: 0,
        has_attachment: false,
        encrypted: false,
        bulk: false,
        body,
    }
}

fn outbox_item(mime: BlobRef, send_at: i64) -> OutboxItem {
    OutboxItem {
        id: OutboxItemId::new(),
        draft: DraftId::new(),
        mime,
        envelope_from: EmailAddress::new("me@company.example"),
        recipients: vec![EmailAddress::new("you@partner.example")],
        state: OutboxState::Pending { send_at: t(send_at) },
        scheduled_locally: true,
        created_at: t(0),
        hold_until: None,
        identity_id: None,
    }
}

fn big_body(seed: u8) -> Vec<u8> {
    let mut v = b"Subject: x\r\n\r\n".to_vec();
    v.extend(std::iter::repeat_n(seed, 4096));
    v
}

fn file_len(p: &Path) -> u64 {
    fs::metadata(p).unwrap().len()
}

fn truncate(p: &Path, len: u64) {
    OpenOptions::new().write(true).open(p).unwrap().set_len(len).unwrap();
}

/// Scenario: Đọc thư và thao tác khi mất kết nối mạng.
/// GIVEN a synced mailbox and no network, WHEN the user opens a downloaded message, marks it
/// read and writes a new draft, THEN content comes from the local SHA-256 blob, the changes are
/// committed to the log and queued durably in `pending-ops` (uploading them is the engine's job).
#[test]
fn offline_read_mark_read_and_new_draft_are_committed_and_queued() {
    let dir = tempfile::tempdir().unwrap();
    let (fx, msg, body) = {
        let store = FileMailStore::open(dir.path()).unwrap();
        let fx = setup(&store);
        let body = big_body(b'a');
        let blob = store.put_blob(fx.account, &body).unwrap();
        assert!(matches!(blob, BlobRef::Sha256 { .. }), "bodies over 1 KiB go to the blob store");
        let msg = message(fx.inbox, 10, Some(blob));
        store.apply(fx.account, vec![StoreMutation::UpsertMessage { message: msg.clone() }]).unwrap();
        (fx, msg, body)
    }; // store dropped: the "sync" session is over, the machine goes offline

    let store = FileMailStore::open(dir.path()).unwrap();
    // Open the message from local storage.
    let stored = store.message(fx.account, msg.id).unwrap().unwrap();
    let read = store.read_blob(fx.account, stored.body.as_ref().unwrap()).unwrap();
    assert_eq!(read, body);

    // Mark as read + queue the op, atomically.
    let seen = Keyword::new(Keyword::SEEN).unwrap();
    let mut updated = stored.clone();
    updated.keywords.insert(seen.clone());
    let op_seen = PendingOp {
        id: PendingOpId::new(),
        created_at: t(20),
        kind: PendingOpKind::SetKeyword { message: msg.id, keyword: seen.clone() },
    };
    store
        .apply(
            fx.account,
            vec![StoreMutation::UpsertMessage { message: updated }, StoreMutation::EnqueueOp { op: op_seen.clone() }],
        )
        .unwrap();

    // Compose a new draft offline.
    let draft_raw = "Subject: Nháp\r\n\r\nxin chào".as_bytes().to_vec();
    let draft_blob = store.put_blob(fx.account, &draft_raw).unwrap();
    assert!(matches!(draft_blob, BlobRef::Inline { .. }), "content up to 1 KiB stays inline");
    let draft_msg = message(fx.drafts, 21, Some(draft_blob));
    let op_draft = PendingOp {
        id: PendingOpId::new(),
        created_at: t(21),
        kind: PendingOpKind::UpsertDraft { draft: DraftId::new(), message: draft_msg.id },
    };
    store
        .apply(
            fx.account,
            vec![
                StoreMutation::UpsertMessage { message: draft_msg.clone() },
                StoreMutation::EnqueueOp { op: op_draft.clone() },
            ],
        )
        .unwrap();
    drop(store);

    // Restart: everything is still there, in order.
    let store = FileMailStore::open(dir.path()).unwrap();
    assert!(store.message(fx.account, msg.id).unwrap().unwrap().keywords.contains(&seen));
    assert_eq!(store.pending_ops(fx.account).unwrap(), vec![op_seen.clone(), op_draft]);
    assert_eq!(store.messages_in_mailbox(fx.account, fx.drafts, ALL).unwrap(), vec![draft_msg]);

    // Once uploaded, completing an op removes it (idempotently).
    store.apply(fx.account, vec![StoreMutation::CompleteOp { id: op_seen.id }]).unwrap();
    store.apply(fx.account, vec![StoreMutation::CompleteOp { id: op_seen.id }]).unwrap();
    assert_eq!(store.pending_ops(fx.account).unwrap().len(), 1);
}

/// Scenario: Ứng dụng tắt đột ngột giữa lúc ghi log — missing commit record.
#[test]
fn crash_before_commit_record_ignores_the_transaction_and_keeps_prior_state() {
    let dir = tempfile::tempdir().unwrap();
    let (fx, first) = {
        let store = FileMailStore::open(dir.path()).unwrap();
        let fx = setup(&store);
        let first = message(fx.inbox, 1, None);
        store.apply(fx.account, vec![StoreMutation::UpsertMessage { message: first.clone() }]).unwrap();
        (fx, first)
    };
    let log = {
        let store = FileMailStore::open(dir.path()).unwrap();
        store.account_log_path(fx.account)
    };
    let good_len = file_len(&log);
    {
        let store = FileMailStore::open(dir.path()).unwrap();
        let second = message(fx.inbox, 2, None);
        store
            .apply(
                fx.account,
                vec![StoreMutation::UpsertMessage { message: second }, StoreMutation::RemoveMessage { id: first.id }],
            )
            .unwrap();
    }
    // Power loss: the commit frame (21 bytes) of the last transaction never reached the disk.
    truncate(&log, file_len(&log) - 21);

    let store = FileMailStore::open(dir.path()).unwrap();
    assert_eq!(store.messages_in_mailbox(fx.account, fx.inbox, ALL).unwrap(), vec![first.clone()]);
    assert!(store.recovered_bytes(fx.account).unwrap() > 0);
    assert_eq!(file_len(&log), good_len, "the torn tail is cut off");

    // New writes after recovery are durable (not hidden behind garbage).
    let third = message(fx.inbox, 3, None);
    store.apply(fx.account, vec![StoreMutation::UpsertMessage { message: third.clone() }]).unwrap();
    drop(store);
    let store = FileMailStore::open(dir.path()).unwrap();
    assert_eq!(store.messages_in_mailbox(fx.account, fx.inbox, ALL).unwrap(), vec![third, first]);
}

/// Scenario: Ứng dụng tắt đột ngột giữa lúc ghi log — checksum broken by a bad write.
#[test]
fn corrupt_checksum_ignores_the_transaction_and_keeps_prior_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileMailStore::open(dir.path()).unwrap();
    let fx = setup(&store);
    let first = message(fx.inbox, 1, None);
    store.apply(fx.account, vec![StoreMutation::UpsertMessage { message: first.clone() }]).unwrap();
    let log = store.account_log_path(fx.account);
    let good_len = file_len(&log);
    store.apply(fx.account, vec![StoreMutation::UpsertMessage { message: message(fx.inbox, 2, None) }]).unwrap();
    drop(store);

    let mut bytes = fs::read(&log).unwrap();
    let idx = usize::try_from(good_len).unwrap() + 40; // inside the second transaction's record
    bytes[idx] ^= 0xff;
    fs::write(&log, &bytes).unwrap();

    let store = FileMailStore::open(dir.path()).unwrap();
    assert_eq!(store.messages_in_mailbox(fx.account, fx.inbox, ALL).unwrap(), vec![first]);
    assert_eq!(file_len(&log), good_len);
}

/// A transaction that fails validation leaves nothing behind, in memory or on disk.
#[test]
fn invalid_transaction_is_all_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileMailStore::open(dir.path()).unwrap();
    let fx = setup(&store);
    let ok = message(fx.inbox, 1, None);
    let orphan = message(MailboxId::new(), 2, None); // mailbox does not exist
    let err = store
        .apply(
            fx.account,
            vec![
                StoreMutation::UpsertMessage { message: ok.clone() },
                StoreMutation::UpsertMessage { message: orphan },
            ],
        )
        .unwrap_err();
    assert!(matches!(err, ErrorCode::NotFound { .. }));
    assert_eq!(store.message(fx.account, ok.id).unwrap(), None);
    drop(store);
    let store = FileMailStore::open(dir.path()).unwrap();
    assert_eq!(store.message(fx.account, ok.id).unwrap(), None);
}

/// Outbox scenarios, durable part: Pending survives a crash; Dispatching is recovered as
/// UncertainNeedsReview and is never auto-removed (the engine drives timing and events).
#[test]
fn outbox_states_survive_restart_and_review_items_cannot_be_dropped_silently() {
    let dir = tempfile::tempdir().unwrap();
    let (fx, pending, dispatching) = {
        let store = FileMailStore::open(dir.path()).unwrap();
        let fx = setup(&store);
        let mime = store.put_blob(fx.account, &big_body(b'm')).unwrap();
        let pending = outbox_item(mime.clone(), 1_000);
        let dispatching = outbox_item(mime, 500);
        store
            .apply(
                fx.account,
                vec![
                    StoreMutation::PutOutbox { item: pending.clone() },
                    StoreMutation::PutOutbox { item: dispatching.clone() },
                ],
            )
            .unwrap();
        store
            .apply(
                fx.account,
                vec![StoreMutation::SetOutboxState {
                    id: dispatching.id,
                    state: OutboxState::Dispatching { started_at: t(600) },
                }],
            )
            .unwrap();
        (fx, pending, dispatching)
    }; // crash

    let store = FileMailStore::open(dir.path()).unwrap();
    let items = store.outbox(fx.account).unwrap();
    assert_eq!(items[0].state, pending.state, "Pending item is still queued with its send_at");
    assert_eq!(items[1].state, OutboxState::Dispatching { started_at: t(600) });

    // Restart recovery (as the engine applies it).
    let recovered = items[1].state.clone().after_restart();
    store
        .apply(fx.account, vec![StoreMutation::SetOutboxState { id: dispatching.id, state: recovered.clone() }])
        .unwrap();
    assert_eq!(recovered, OutboxState::UncertainNeedsReview { started_at: t(600) });

    // Never resent automatically, never removed except by explicit user discard.
    let resend =
        StoreMutation::SetOutboxState { id: dispatching.id, state: OutboxState::Dispatching { started_at: t(700) } };
    assert!(matches!(store.apply(fx.account, vec![resend]), Err(ErrorCode::InvalidTransition { .. })));
    let withdraw = StoreMutation::RemoveOutbox { id: dispatching.id, reason: OutboxRemoval::Withdrawn };
    assert!(matches!(store.apply(fx.account, vec![withdraw]), Err(ErrorCode::InvalidTransition { .. })));
    assert_eq!(store.outbox(fx.account).unwrap().len(), 2);

    // Undo send on the Pending item is allowed.
    store
        .apply(fx.account, vec![StoreMutation::RemoveOutbox { id: pending.id, reason: OutboxRemoval::Withdrawn }])
        .unwrap();
    assert_eq!(store.outbox(fx.account).unwrap().len(), 1);
}

#[test]
fn blobs_are_deduplicated_and_verified_on_read() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileMailStore::open(dir.path()).unwrap();
    let fx = setup(&store);
    let body = big_body(b'z');
    let a = store.put_blob(fx.account, &body).unwrap();
    let b = store.put_blob(fx.account, &body).unwrap();
    assert_eq!(a, b);
    let BlobRef::Sha256 { hash, .. } = &a else { panic!("expected a hashed blob") };
    let hex = hash.to_hex();
    let path = dir.path().join("accounts").join(fx.account.to_string()).join("blobs").join(&hex[..2]).join(&hex[2..]);
    assert!(path.exists());

    let mut tampered = body.clone();
    tampered[100] ^= 1;
    fs::write(&path, tampered).unwrap();
    assert_eq!(store.read_blob(fx.account, &a), Err(ErrorCode::StorageCorrupted));
    fs::remove_file(&path).unwrap();
    assert!(matches!(store.read_blob(fx.account, &a), Err(ErrorCode::NotFound { .. })));
}

#[test]
fn server_ids_map_to_stable_ids_and_uidvalidity_reset_drops_only_that_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileMailStore::open(dir.path()).unwrap();
    let fx = setup(&store);
    let msg = message(fx.inbox, 1, None);
    let imap = ServerMessageRef::Imap { mailbox: fx.inbox, uidvalidity: 7, uid: 42 };
    let gmail = ServerMessageRef::Gmail { msgid: GmailMsgId(99) };
    store
        .apply(
            fx.account,
            vec![
                StoreMutation::UpsertMessage { message: msg.clone() },
                StoreMutation::MapServerId { message: msg.id, server: imap.clone() },
                StoreMutation::MapServerId { message: msg.id, server: gmail.clone() },
            ],
        )
        .unwrap();
    assert_eq!(store.resolve_server_ref(fx.account, &gmail).unwrap(), Some(msg.id));
    assert_eq!(store.server_refs(fx.account, msg.id).unwrap().len(), 2);

    store.apply(fx.account, vec![StoreMutation::ClearImapMapping { mailbox: fx.inbox }]).unwrap();
    assert_eq!(store.resolve_server_ref(fx.account, &imap).unwrap(), None);
    assert_eq!(store.resolve_server_ref(fx.account, &gmail).unwrap(), Some(msg.id), "X-GM-MSGID keeps the identity");
    assert!(store.message(fx.account, msg.id).unwrap().is_some(), "the message itself is not lost");

    store.apply(fx.account, vec![StoreMutation::RemoveMessage { id: msg.id }]).unwrap();
    assert_eq!(store.resolve_server_ref(fx.account, &gmail).unwrap(), None);
}

#[test]
fn compaction_shrinks_the_log_keeps_state_and_drops_unreferenced_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let options = StoreOptions { blob_gc_grace: Duration::ZERO };
    let store = FileMailStore::open_with(dir.path(), options).unwrap();
    let fx = setup(&store);
    let kept = store.put_blob(fx.account, &big_body(b'k')).unwrap();
    let _orphan = store.put_blob(fx.account, &big_body(b'o')).unwrap();
    let mut msg = message(fx.inbox, 1, Some(kept.clone()));
    for i in 0..50 {
        msg.subject = format!("rev {i}");
        store.apply(fx.account, vec![StoreMutation::UpsertMessage { message: msg.clone() }]).unwrap();
    }
    let cursor = SyncCursor::Jmap { state: "s42".into() };
    store
        .apply(fx.account, vec![StoreMutation::SetSyncCursor { scope: SyncScope::Account, cursor: cursor.clone() }])
        .unwrap();

    let stats = store.compact(fx.account).unwrap();
    assert!(stats.log_bytes_after < stats.log_bytes_before);
    assert_eq!(stats.blobs_removed, 1);
    drop(store);

    let store = FileMailStore::open_with(dir.path(), options).unwrap();
    assert_eq!(store.message(fx.account, msg.id).unwrap(), Some(msg));
    assert_eq!(store.read_blob(fx.account, &kept).unwrap(), big_body(b'k'));
    assert_eq!(store.sync_cursor(fx.account, &SyncScope::Account).unwrap(), Some(cursor));
    assert_eq!(store.mailboxes(fx.account).unwrap().len(), 2);
}

#[test]
fn a_second_process_cannot_open_the_same_store() {
    let dir = tempfile::tempdir().unwrap();
    let _first = FileMailStore::open(dir.path()).unwrap();
    assert!(matches!(FileMailStore::open(dir.path()), Err(ErrorCode::StoreLocked)));
}

#[test]
fn accounts_are_isolated_and_purge_removes_only_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileMailStore::open(dir.path()).unwrap();
    let a = setup(&store);
    let b = setup(&store);
    store.apply(a.account, vec![StoreMutation::UpsertMessage { message: message(a.inbox, 1, None) }]).unwrap();
    // B cannot see or reference A's mailbox.
    let cross = store.apply(b.account, vec![StoreMutation::UpsertMessage { message: message(a.inbox, 2, None) }]);
    assert!(cross.is_err());

    store.purge_account(a.account).unwrap();
    assert!(!dir.path().join("accounts").join(a.account.to_string()).exists());
    assert!(matches!(store.mailboxes(a.account), Err(ErrorCode::NotFound { .. })));
    assert_eq!(store.mailboxes(b.account).unwrap().len(), 2);
    drop(store);
    let store = FileMailStore::open(dir.path()).unwrap();
    assert_eq!(store.accounts().unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), vec![b.account]);
}

#[test]
fn unknown_format_is_refused_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let account = {
        let store = FileMailStore::open(dir.path()).unwrap();
        setup(&store).account
    };
    let log = dir.path().join("accounts").join(account.to_string()).join("mail.vmlog");

    let mut newer = fs::read(&log).unwrap();
    newer[8] = 2; // format_version = 2
    fs::write(&log, &newer).unwrap();
    let store = FileMailStore::open(dir.path()).unwrap();
    assert_eq!(store.mailboxes(account), Err(ErrorCode::StorageFormatUnsupported { found: 2, supported: 1 }));
    drop(store);

    fs::write(&log, b"this is not a VietMail log at all").unwrap();
    let store = FileMailStore::open(dir.path()).unwrap();
    assert_eq!(store.mailboxes(account), Err(ErrorCode::StorageCorrupted));
    assert_eq!(fs::read(&log).unwrap(), b"this is not a VietMail log at all");
}

#[test]
fn removing_a_parent_with_children_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileMailStore::open(dir.path()).unwrap();
    let fx = setup(&store);
    let child = MailboxRecord { parent: Some(fx.inbox), ..mailbox(MailboxId::new(), "Khách hàng", None) };
    store.apply(fx.account, vec![StoreMutation::UpsertMailbox { mailbox: child.clone() }]).unwrap();
    assert!(store.apply(fx.account, vec![StoreMutation::RemoveMailbox { id: fx.inbox }]).is_err());
    store.apply(fx.account, vec![StoreMutation::RemoveMailbox { id: child.id }]).unwrap();
    store.apply(fx.account, vec![StoreMutation::RemoveMailbox { id: fx.inbox }]).unwrap();
    assert_eq!(store.mailboxes(fx.account).unwrap().len(), 1);
}

#[test]
fn settings_persist_list_by_prefix_and_pin_their_blobs_through_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let options = StoreOptions { blob_gc_grace: Duration::ZERO };
    let store = FileMailStore::open_with(dir.path(), options).unwrap();
    let fx = setup(&store);
    let pinned = store.put_blob(fx.account, &big_body(b'p')).unwrap();
    let put = |key: &str, value: &str, blobs: Vec<BlobRef>| StoreMutation::PutSetting {
        key: key.into(),
        value: value.into(),
        blobs,
    };
    store
        .apply(
            fx.account,
            vec![
                put("draft/b", "{\"n\":2}", vec![pinned.clone()]),
                put("draft/a", "{\"n\":1}", Vec::new()),
                put("signatures", "{}", Vec::new()),
            ],
        )
        .unwrap();
    // A failing transaction leaves the settings untouched.
    let bad = vec![put("draft/c", "{}", Vec::new()), StoreMutation::RemoveMailbox { id: fx.inbox }, StoreMutation::UpsertMessage {
        message: message(MailboxId::new(), 9, None),
    }];
    assert!(store.apply(fx.account, bad).is_err());

    let drafts: Vec<String> = store.settings(fx.account, "draft/").unwrap().into_iter().map(|(k, _)| k).collect();
    assert_eq!(drafts, ["draft/a", "draft/b"]);
    store.compact(fx.account).unwrap();
    drop(store);

    let store = FileMailStore::open_with(dir.path(), options).unwrap();
    assert_eq!(store.setting(fx.account, "draft/b").unwrap().as_deref(), Some("{\"n\":2}"));
    assert_eq!(store.read_blob(fx.account, &pinned).unwrap(), big_body(b'p'), "a setting keeps its blob alive");
    store.apply(fx.account, vec![StoreMutation::RemoveSetting { key: "draft/b".into() }]).unwrap();
    store.apply(fx.account, vec![StoreMutation::RemoveSetting { key: "draft/b".into() }]).unwrap();
    assert_eq!(store.setting(fx.account, "draft/b").unwrap(), None);
    assert_eq!(store.compact(fx.account).unwrap().blobs_removed, 1, "unpinned blob is collected");
}
