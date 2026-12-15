//! email-messaging › Two-Way Synchronization (offline queue, resync, server-deleted targets,
//! Gmail dedupe, draft conflicts), push, and email-search › Server Expansion.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::collections::BTreeSet;
use std::time::Duration;

use support::{DAY_MS, FakeServer, Flavor, HOUR_MS, Harness, T0, kw, mail};
use vietmail_core_types::{EmailAddress, ErrorCode, Keyword, MailboxRole, ProviderKind, UtcTimestamp};
use vietmail_engine::{Command, CommandResult, Conflict, DomainEvent, DraftContent, DraftKind, Query, QueryResult};
use vietmail_ports::{MailStore, Page, RemoteOp, SyncScope};

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

async fn new_draft(h: &Harness, account: vietmail_core_types::AccountId, subject: &str, text: &str) -> vietmail_core_types::DraftId {
    let CommandResult::Draft { draft } = h.exec(Command::CreateDraft { account, kind: DraftKind::New }).await else { panic!() };
    let content = DraftContent {
        to: vec![EmailAddress::new("team@company.example")],
        subject: subject.into(),
        text: text.into(),
        ..DraftContent::default()
    };
    h.exec(Command::UpdateDraft { account, draft: draft.id, content }).await;
    draft.id
}

/// email-messaging › Đọc thư và thao tác khi mất kết nối mạng.
#[tokio::test(flavor = "multi_thread")]
async fn offline_reads_come_from_local_blobs_and_queued_ops_flush_after_reconnect_and_restart() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "me@company.example");
    let key = server.deliver(mail("a@x.example", "me@company.example", "Họp giao ban", "m1@x", "Nội dung họp"), &["Inbox"], at(T0 - HOUR_MS));
    let a = h.add("me@company.example", ProviderKind::Stalwart, &server).await;
    h.sync(a).await;
    let msg = h.by_subject(a, h.role(a, MailboxRole::Inbox), "Họp giao ban");

    server.st().offline = true;
    let CommandResult::Body { raw } = h.exec(Command::LoadBody { account: a, message: msg.id }).await else { panic!() };
    assert!(String::from_utf8_lossy(&raw).contains("Nội dung họp"), "read from the local SHA-256 blob");
    h.exec(Command::SetKeyword { account: a, message: msg.id, keyword: kw(Keyword::SEEN), set: true }).await;
    new_draft(&h, a, "Offline draft", "written-offline").await;
    assert!(h.message(a, msg.id).unwrap().keywords.contains(&kw(Keyword::SEEN)), "applied locally at once");
    assert_eq!(h.pending(a), 2);
    assert_eq!(h.try_exec(Command::SyncNow { account: a }).await, Err(ErrorCode::NetworkUnavailable));
    assert_eq!(h.pending(a), 2, "nothing lost while offline");

    // The queue is durable: it survives closing the app.
    let h = h.restart().await;
    let record = h.store.accounts().unwrap().into_iter().find(|r| r.id == a).unwrap();
    server.st().offline = false;
    h.attach(record, &server).await;
    let report = h.sync(a).await;
    assert_eq!(report.ops_pushed, 2);
    assert_eq!(h.pending(a), 0);
    assert_eq!(server.keywords(key), vec![Keyword::SEEN.to_owned()]);
    assert!(server.texts_in("Drafts").iter().any(|t| t.contains("written-offline")));
}

/// email-messaging › Đồng bộ lại an toàn khi IMAP đổi UIDVALIDITY.
#[tokio::test(flavor = "multi_thread")]
async fn imap_uidvalidity_change_resyncs_the_mailbox_without_duplicates() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Imap, "me@company.example");
    for i in 0..3 {
        server.deliver(mail("a@x.example", "me@company.example", &format!("M{i}"), &format!("m{i}@x"), "hi"), &["INBOX"], at(T0 - HOUR_MS));
    }
    let a = h.add("me@company.example", ProviderKind::GenericImap, &server).await;
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let before: BTreeSet<_> = h.messages(a, inbox).iter().map(|m| m.id).collect();
    assert_eq!(before.len(), 3);

    server.reset_uidvalidity();
    h.sync(a).await;
    let after: BTreeSet<_> = h.messages(a, inbox).iter().map(|m| m.id).collect();
    assert_eq!(after, before, "same local messages, no duplicate, no loss");
    // The new UIDs are what is mapped now: operations reach the right message.
    let first = *after.iter().next().unwrap();
    h.exec(Command::SetKeyword { account: a, message: first, keyword: kw(Keyword::FLAGGED), set: true }).await;
    h.sync(a).await;
    assert_eq!(server.st().msgs.iter().filter(|m| m.keywords.contains(&kw(Keyword::FLAGGED))).count(), 1);
}

/// email-messaging › Đồng bộ lại an toàn khi JMAP trả cannotCalculateChanges.
#[tokio::test(flavor = "multi_thread")]
async fn jmap_cannot_calculate_changes_resyncs_the_account_without_duplicates() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "me@company.example");
    server.deliver(mail("a@x.example", "me@company.example", "A", "a@x", "hi"), &["Inbox"], at(T0 - HOUR_MS));
    let gone = server.deliver(mail("a@x.example", "me@company.example", "B", "b@x", "hi"), &["Inbox"], at(T0 - HOUR_MS));
    let a = h.add("me@company.example", ProviderKind::Stalwart, &server).await;
    h.sync(a).await;
    server.destroy(gone);
    server.deliver(mail("a@x.example", "me@company.example", "C", "c@x", "hi"), &["Inbox"], at(T0));
    server.st().resync_once = true;
    h.sync(a).await;
    let subjects: BTreeSet<String> = h.messages(a, h.role(a, MailboxRole::Inbox)).into_iter().map(|m| m.subject).collect();
    assert_eq!(subjects, BTreeSet::from(["A".to_owned(), "C".to_owned()]));
}

/// email-messaging › Xử lý thao tác offline trên thư đã bị xóa ở server.
#[tokio::test(flavor = "multi_thread")]
async fn an_offline_op_on_a_message_deleted_on_the_server_is_dropped_without_resurrecting_it() {
    for flavor in [Flavor::Jmap, Flavor::Imap] {
        let h = Harness::new();
        let server = FakeServer::new(flavor, "me@company.example");
        let inbox_name = if flavor == Flavor::Jmap { "Inbox" } else { "INBOX" };
        let key = server.deliver(mail("a@x.example", "me@company.example", "Gone", "gone@x", "hi"), &[inbox_name], at(T0 - HOUR_MS));
        let a = h.add("me@company.example", flavor.provider(), &server).await;
        h.sync(a).await;
        let msg = h.by_subject(a, h.role(a, MailboxRole::Inbox), "Gone");
        server.st().offline = true;
        h.exec(Command::SetKeyword { account: a, message: msg.id, keyword: kw(Keyword::SEEN), set: true }).await;
        server.destroy(key);
        server.st().offline = false;
        h.sync(a).await;
        assert!(h.message(a, msg.id).is_none(), "{flavor:?}: removed locally");
        assert_eq!(h.pending(a), 0, "{flavor:?}: the op is cancelled");
        assert!(server.st().msgs.is_empty(), "{flavor:?}: not resurrected on the server");
    }
}

/// email-messaging › khử trùng Gmail theo X-GM-MSGID; di chuyển = cập nhật nhãn nguồn/đích.
#[tokio::test(flavor = "multi_thread")]
async fn gmail_keeps_one_record_per_message_and_moves_by_relabelling() {
    let h = Harness::new();
    let gmail = FakeServer::new(Flavor::Gmail, "me@gmail.example");
    gmail.add_mailbox("Work");
    gmail.add_mailbox("Projects");
    let key = gmail.deliver(mail("a@x.example", "me@gmail.example", "Labelled", "l@x", "hi"), &["INBOX", "Work"], at(T0 - HOUR_MS));
    let a = h.add("me@gmail.example", ProviderKind::Gmail, &gmail).await;
    h.sync(a).await;
    let (inbox, work, projects) = (h.role(a, MailboxRole::Inbox), h.mailbox_named(a, "Work"), h.mailbox_named(a, "Projects"));
    let in_inbox = h.by_subject(a, inbox, "Labelled");
    let in_work = h.by_subject(a, work, "Labelled");
    assert_eq!(in_inbox.id, in_work.id, "one record for both labels");
    assert_eq!(in_inbox.mailboxes, BTreeSet::from([inbox, work]));

    h.exec(Command::MoveMessage { account: a, message: in_inbox.id, from: inbox, to: projects }).await;
    h.sync(a).await;
    h.sync(a).await;
    let ops = gmail.st().applied.clone();
    assert!(ops.iter().any(|op| matches!(op, RemoteOp::PatchMailboxes { add, remove, .. }
        if add == &vec![gmail.mailbox("Projects")] && remove == &vec![gmail.mailbox("INBOX")])));
    let boxes: BTreeSet<_> = gmail.msg(key).unwrap().boxes.into_iter().collect();
    assert_eq!(boxes, BTreeSet::from([gmail.mailbox("Work"), gmail.mailbox("Projects")]));
    let local = h.message(a, in_inbox.id).unwrap();
    assert_eq!(local.mailboxes, BTreeSet::from([work, projects]));
    assert!(h.messages(a, inbox).is_empty());
}

/// Gmail's Important marker is the server's: switched off on the web it leaves the record
/// (under every label) without ever turning into a star or a queued change of this device.
#[tokio::test(flavor = "multi_thread")]
async fn gmail_importance_switched_off_remotely_leaves_the_star_alone() {
    let h = Harness::new();
    let gmail = FakeServer::new(Flavor::Gmail, "me@gmail.example");
    gmail.add_mailbox("Work");
    let key = gmail.deliver(mail("a@x.example", "me@gmail.example", "Quan trọng", "i@x", "hi"), &["INBOX", "Work"], at(T0 - HOUR_MS));
    gmail.touch_keywords(key, &[Keyword::IMPORTANT], &[]);
    let a = h.add("me@gmail.example", ProviderKind::Gmail, &gmail).await;
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let id = h.by_subject(a, inbox, "Quan trọng").id;
    let local = h.message(a, id).unwrap();
    assert!(local.keywords.contains(&kw(Keyword::IMPORTANT)) && !local.keywords.contains(&kw(Keyword::FLAGGED)));

    // Starred, then no longer important, on another device.
    gmail.touch_keywords(key, &[Keyword::FLAGGED], &[]);
    h.sync(a).await;
    gmail.touch_keywords(key, &[], &[Keyword::IMPORTANT]);
    h.sync(a).await;
    let local = h.message(a, id).unwrap();
    assert!(!local.keywords.contains(&kw(Keyword::IMPORTANT)), "importance off is reflected");
    assert!(local.keywords.contains(&kw(Keyword::FLAGGED)), "the star is untouched");
    let QueryResult::Threads { threads, .. } =
        h.query(Query::Threads { account: a, mailbox: inbox, sort: vietmail_engine::ThreadSort::DateDesc, pinned_first: false, page: Page { offset: 0, limit: 10 }, focus: None }).await
    else {
        panic!()
    };
    assert!(threads.iter().all(|t| !t.important) && threads.iter().any(|t| t.flagged));

    // Star off too: nothing local was ever queued, so nothing is pushed back.
    gmail.touch_keywords(key, &[], &[Keyword::FLAGGED]);
    h.sync(a).await;
    let local = h.message(a, id).unwrap();
    assert!(!local.keywords.contains(&kw(Keyword::FLAGGED)) && !local.keywords.contains(&kw(Keyword::IMPORTANT)));
    assert!(h.store.pending_ops(a).unwrap().is_empty());
    assert!(gmail.st().applied.is_empty(), "no keyword change was sent to Gmail");
    assert!(gmail.keywords(key).is_empty());
}

/// Gmail (CONDSTORE) reports flag changes of messages older than the sync window too, flags
/// only: one opened here from a server search follows them; one never stored here does not
/// show up as a new, blank message.
#[tokio::test(flavor = "multi_thread")]
async fn gmail_flag_changes_past_the_window_update_opened_messages_and_add_no_blank_ones() {
    let h = Harness::new();
    let gmail = FakeServer::new(Flavor::Gmail, "me@gmail.example");
    let opened_key =
        gmail.deliver(mail("a@x.example", "me@gmail.example", "Hợp đồng cũ", "old1@x", "hợp đồng"), &["INBOX"], at(T0 - 200 * DAY_MS));
    let other_key = gmail.deliver(mail("a@x.example", "me@gmail.example", "Thư cũ khác", "old2@x", "khác"), &["INBOX"], at(T0 - 200 * DAY_MS));
    gmail.deliver(mail("a@x.example", "me@gmail.example", "Thư mới", "new@x", "mới"), &["INBOX"], at(T0 - DAY_MS));
    let a = h.add("me@gmail.example", ProviderKind::Gmail, &gmail).await;
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    assert_eq!(h.messages(a, inbox).len(), 1, "only the window is local");
    let query = Query::SearchServer { account: a, query: "hop dong".into(), mailbox: None, page: Page { offset: 0, limit: 5 } };
    let QueryResult::ServerHits { hits, .. } = h.query(query).await else { panic!() };
    let CommandResult::Message { message: opened } = h.exec(Command::OpenServerHit { account: a, hit: hits[0].clone() }).await else {
        panic!()
    };

    gmail.st().condstore_past_window = true;
    gmail.touch_keywords(opened_key, &[Keyword::IMPORTANT, Keyword::FLAGGED], &[]);
    gmail.touch_keywords(other_key, &[Keyword::FLAGGED], &[]);
    let report = h.sync(a).await;
    assert_eq!(report.new_messages, 0, "nothing new arrived");
    let local = h.messages(a, inbox);
    assert_eq!(local.len(), 2, "the opened old message and the new one, no blank row");
    assert!(local.iter().all(|m| !m.subject.is_empty()));
    let kept = h.message(a, opened).unwrap();
    assert!(kept.keywords.contains(&kw(Keyword::IMPORTANT)) && kept.keywords.contains(&kw(Keyword::FLAGGED)));

    gmail.touch_keywords(opened_key, &[], &[Keyword::IMPORTANT]);
    h.sync(a).await;
    let kept = h.message(a, opened).unwrap();
    assert!(!kept.keywords.contains(&kw(Keyword::IMPORTANT)) && kept.keywords.contains(&kw(Keyword::FLAGGED)));
    assert!(kept.body.is_some() && kept.subject == "Hợp đồng cũ", "the opened copy keeps its content");
}

/// email-messaging › Two-Way Sync: new messages are downloaded in one batch per scope, and a
#[tokio::test(flavor = "multi_thread")]
async fn gmail_replaces_the_drafts_uid_even_after_sync_learns_the_global_id() {
    let h = Harness::new();
    let gmail = FakeServer::new(Flavor::Gmail, "me@gmail.example");
    let account = h.add("me@gmail.example", ProviderKind::Gmail, &gmail).await;
    h.sync(account).await;
    let draft = new_draft(&h, account, "Plan", "first").await;
    h.sync(account).await;
    let folder = h.role(account, MailboxRole::Drafts);
    for text in ["second", "third"] {
        h.sync(account).await;
        let listed = h.messages(account, folder);
        assert_eq!(listed.len(), 1);
        assert_eq!(h.store.server_refs(account, listed[0].id).unwrap().len(), 2);
        let content = DraftContent { subject: "Plan".into(), text: text.into(), ..DraftContent::default() };
        h.exec(Command::UpdateDraft { account, draft, content }).await;
        h.sync(account).await;
        let copies = gmail.texts_in("[Gmail]/Drafts");
        assert_eq!(copies.len(), 1);
        assert!(copies[0].contains(text));
        h.sync(account).await;
        assert_eq!(h.messages(account, folder).len(), 1);
    }
    h.exec(Command::DiscardDraft { account, draft }).await;
    h.sync(account).await;
    assert!(gmail.msgs_in("[Gmail]/Drafts").is_empty());
}

/// Gmail message listed under several labels is downloaded once.
#[tokio::test(flavor = "multi_thread")]
async fn new_message_bodies_download_once_in_one_batch() {
    let h = Harness::new();
    let gmail = FakeServer::new(Flavor::Gmail, "me@gmail.example");
    gmail.add_mailbox("Work");
    for (i, subject) in ["Một", "Hai", "Ba"].into_iter().enumerate() {
        let id = format!("b{i}@x");
        gmail.deliver(mail("a@x.example", "me@gmail.example", subject, &id, "nội dung"), &["INBOX", "Work"], at(T0 - HOUR_MS));
    }
    let a = h.add("me@gmail.example", ProviderKind::Gmail, &gmail).await;
    h.sync(a).await;
    let batches: Vec<usize> = gmail.st().raw_batches.iter().map(Vec::len).collect();
    assert_eq!(batches, vec![3], "one request for the three, none again for the Work label");
    assert!(h.by_subject(a, h.role(a, MailboxRole::Inbox), "Hai").body.is_some(), "kept offline");

    gmail.deliver(mail("a@x.example", "me@gmail.example", "Bốn", "b3@x", "mới"), &["INBOX"], at(T0));
    h.sync(a).await;
    let batches: Vec<usize> = gmail.st().raw_batches.iter().map(Vec::len).collect();
    assert_eq!(batches, vec![3, 1], "only the new message");
}

/// email-messaging › Phát hiện xung đột khi bản nháp bị sửa đồng thời trên hai thiết bị.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_edited_on_two_devices_keeps_both_versions_and_raises_a_conflict() {
    for flavor in [Flavor::Jmap, Flavor::Imap] {
        let mut h = Harness::new();
        let server = FakeServer::new(flavor, "me@company.example");
        let a = h.add("me@company.example", flavor.provider(), &server).await;
        h.sync(a).await;
        let draft = new_draft(&h, a, "Plan", "version-one").await;
        h.sync(a).await;
        let uploaded = server.msgs_in("Drafts");
        assert_eq!(uploaded.len(), 1, "{flavor:?}");

        // This device edits offline while another device saves a newer version.
        let content = DraftContent { subject: "Plan".into(), text: "mine-offline".into(), ..DraftContent::default() };
        h.exec(Command::UpdateDraft { account: a, draft, content }).await;
        server.replace_draft(uploaded[0].key, mail("me@company.example", "team@company.example", "Plan", "other@device", "theirs-newer"));
        h.drain();
        h.sync(a).await;
        h.sync(a).await;

        let texts = server.texts_in("Drafts");
        assert!(texts.iter().any(|t| t.contains("theirs-newer")), "{flavor:?}: the server version is kept");
        assert!(texts.iter().any(|t| t.contains("mine-offline")), "{flavor:?}: the local version is kept separately");
        let events = h.drain();
        assert!(events.contains(&DomainEvent::ConflictDetected { account: a, conflict: Conflict::Draft { draft } }), "{flavor:?}");
        let QueryResult::Draft { draft: Some(local) } = h.query(Query::Draft { account: a, draft }).await else { panic!() };
        assert!(local.conflict_copy);
        assert_eq!(local.content.text, "mine-offline");
        let drafts_box = h.role(a, MailboxRole::Drafts);
        assert_eq!(h.messages(a, drafts_box).len(), 2, "{flavor:?}: both versions listed, nothing silently overwritten");
    }
}

async fn wait_for_pass(server: &FakeServer, count: usize) {
    while server.wait_calls.load(std::sync::atomic::Ordering::SeqCst) < count {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn imap_push_refreshes_flags_on_existing_messages_alongside_new_arrivals() {
    let h = Harness::background();
    h.engine.start().await.unwrap();
    let server = FakeServer::new(Flavor::Imap, "me@company.example");
    let key = server.deliver(mail("a@x.example", "me@company.example", "Existing", "a@x", "hi"), &["INBOX"], at(T0));
    let a = h.add("me@company.example", ProviderKind::GenericImap, &server).await;
    tokio::time::timeout(Duration::from_secs(10), wait_for_pass(&server, 1)).await.expect("initial sync");
    let inbox = h.role(a, MailboxRole::Inbox);
    let existing = h.by_subject(a, inbox, "Existing");
    assert!(!existing.keywords.contains(&kw(Keyword::SEEN)));
    assert_eq!(server.st().list_mailbox_calls, 1);
    let _ = server.take_fetched_scopes();

    server.touch_keywords(key, &[Keyword::SEEN], &[]);
    server.deliver(mail("a@x.example", "me@company.example", "New", "b@x", "hi"), &["INBOX"], at(T0));
    tokio::time::timeout(Duration::from_secs(4), wait_for_pass(&server, 2)).await.expect("push before the five-second poll");
    assert_eq!(h.messages(a, inbox).len(), 2);
    assert!(h.message(a, existing.id).unwrap().keywords.contains(&kw(Keyword::SEEN)));
    assert_eq!(server.st().list_mailbox_calls, 1, "push does not refresh mailbox tree");
    assert_eq!(server.take_fetched_scopes(), vec![SyncScope::Mailbox { id: inbox }], "push checks only Inbox");
}

#[tokio::test(flavor = "multi_thread")]
async fn imap_checks_inbox_after_five_seconds_without_push() {
    let h = Harness::background_with_push_timeout(Duration::from_secs(7));
    h.engine.start().await.unwrap();
    let server = FakeServer::new(Flavor::Imap, "me@company.example");
    let a = h.add("me@company.example", ProviderKind::GenericImap, &server).await;

    tokio::time::timeout(Duration::from_secs(10), wait_for_pass(&server, 1)).await.expect("initial sync");
    let inbox = h.role(a, MailboxRole::Inbox);
    let sent = h.role(a, MailboxRole::Sent);
    assert_eq!(server.st().list_mailbox_calls, 1);
    let initial_scopes = server.take_fetched_scopes();
    assert!(initial_scopes.contains(&SyncScope::Mailbox { id: inbox }));
    assert!(initial_scopes.contains(&SyncScope::Mailbox { id: sent }));
    assert_eq!(server.st().wait_timeouts[0], Duration::from_secs(5), "wait caps at the 5s Inbox fallback");

    let silent_started = tokio::time::Instant::now();
    server.add_mailbox("Archive");
    server.deliver_silently(mail("a@x.example", "me@company.example", "Silent", "silent@x", "hi"), &["INBOX"], at(T0));
    server.deliver_silently(mail("a@x.example", "me@company.example", "Silent Sent", "silent-sent@x", "hi"), &["Sent"], at(T0));

    tokio::time::timeout(Duration::from_secs(7), wait_for_pass(&server, 2)).await.expect("Inbox fallback");
    assert!(silent_started.elapsed() >= Duration::from_millis(4500), "fallback waited for the 5s interval");
    assert_eq!(h.messages(a, inbox).len(), 1);
    assert_eq!(h.by_subject(a, inbox, "Silent").subject, "Silent");
    assert!(h.messages(a, sent).is_empty(), "5s fallback must stay Inbox-only until the full deadline");
    assert_eq!(server.st().list_mailbox_calls, 1, "5s fallback must not refresh mailbox tree");
    assert!(!h.mailboxes(a).iter().any(|m| m.name == "Archive"));
    assert_eq!(server.take_fetched_scopes(), vec![SyncScope::Mailbox { id: inbox }]);
    let remaining_wait = server.st().wait_timeouts[1];
    assert!(remaining_wait < Duration::from_secs(3), "Inbox fallback must preserve the remaining full deadline: {remaining_wait:?}");

    tokio::time::timeout(Duration::from_secs(5), wait_for_pass(&server, 3)).await.expect("full refresh at deadline");
    assert_eq!(server.st().list_mailbox_calls, 2, "full deadline refreshes the mailbox tree");
    let archive = h.mailbox_named(a, "Archive");
    assert_eq!(h.messages(a, sent).len(), 1);
    assert_eq!(h.by_subject(a, sent, "Silent Sent").subject, "Silent Sent");
    let full_scopes = server.take_fetched_scopes();
    assert!(full_scopes.contains(&SyncScope::Mailbox { id: inbox }));
    assert!(full_scopes.contains(&SyncScope::Mailbox { id: sent }));
    assert!(full_scopes.contains(&SyncScope::Mailbox { id: archive }));
    assert_eq!(server.st().wait_timeouts[2], Duration::from_secs(5), "after full refresh, wait caps at 5s again");
}

#[tokio::test(flavor = "multi_thread")]
async fn imap_push_stays_inbox_only_and_preserves_full_refresh_deadline() {
    let push_timeout = Duration::from_secs(2);
    let h = Harness::background_with_push_timeout(push_timeout);
    h.engine.start().await.unwrap();
    let server = FakeServer::new(Flavor::Imap, "me@company.example");
    let a = h.add("me@company.example", ProviderKind::GenericImap, &server).await;

    tokio::time::timeout(Duration::from_secs(10), wait_for_pass(&server, 1)).await.expect("initial sync");
    let inbox = h.role(a, MailboxRole::Inbox);
    let sent = h.role(a, MailboxRole::Sent);
    assert_eq!(server.st().list_mailbox_calls, 1);
    let _ = server.take_fetched_scopes();

    server.add_mailbox("Archive");
    server.deliver_silently(mail("a@x.example", "me@company.example", "Sent Later", "sent-later@x", "hi"), &["Sent"], at(T0));
    server.deliver(mail("a@x.example", "me@company.example", "Push 1", "push1@x", "hi"), &["INBOX"], at(T0));

    tokio::time::timeout(Duration::from_millis(1500), wait_for_pass(&server, 2)).await.expect("first push");
    assert_eq!(h.messages(a, inbox).len(), 1);
    assert!(h.messages(a, sent).is_empty(), "push must not sync non-Inbox folders");
    assert_eq!(server.st().list_mailbox_calls, 1, "push must not refresh mailbox tree");
    assert_eq!(server.take_fetched_scopes(), vec![SyncScope::Mailbox { id: inbox }]);

    server.deliver(mail("a@x.example", "me@company.example", "Push 2", "push2@x", "hi"), &["INBOX"], at(T0));
    tokio::time::timeout(Duration::from_millis(1500), wait_for_pass(&server, 3)).await.expect("second push");
    assert_eq!(h.messages(a, inbox).len(), 2);
    assert!(h.messages(a, sent).is_empty(), "repeated pushes stay Inbox-only");
    assert_eq!(server.st().list_mailbox_calls, 1);
    assert_eq!(server.take_fetched_scopes(), vec![SyncScope::Mailbox { id: inbox }]);
    assert!(server.st().wait_timeouts[2] < push_timeout, "push must not reset the full refresh deadline");

    tokio::time::timeout(Duration::from_secs(4), wait_for_pass(&server, 4)).await.expect("full refresh at deadline");
    assert_eq!(server.st().list_mailbox_calls, 2);
    let archive = h.mailbox_named(a, "Archive");
    assert_eq!(h.messages(a, sent).len(), 1);
    assert_eq!(h.by_subject(a, sent, "Sent Later").subject, "Sent Later");
    let full_scopes = server.take_fetched_scopes();
    assert!(full_scopes.contains(&SyncScope::Mailbox { id: inbox }));
    assert!(full_scopes.contains(&SyncScope::Mailbox { id: sent }));
    assert!(full_scopes.contains(&SyncScope::Mailbox { id: archive }));
}

/// email-messaging › push (IMAP IDLE / JMAP EventSource).
#[tokio::test(flavor = "multi_thread")]
async fn a_server_push_triggers_a_sync_in_the_background() {
    let mut h = Harness::background();
    h.engine.start().await.unwrap();
    let server = FakeServer::new(Flavor::Jmap, "me@company.example");
    let a = h.add("me@company.example", ProviderKind::Stalwart, &server).await;
    let waiting = async {
        while server.wait_calls.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), waiting).await.expect("the loop waits for a push");
    server.deliver(mail("a@x.example", "me@company.example", "Pushed", "p@x", "hi"), &["Inbox"], at(T0));
    let arrived = async {
        loop {
            if let Ok(DomainEvent::MessageArrived { account, .. }) = h.events.recv().await
                && account == a
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), arrived).await.expect("synced on push");
    assert_eq!(h.messages(a, h.role(a, MailboxRole::Inbox)).len(), 1);
}

/// email-search › Tìm kiếm thêm kết quả ngoài cửa sổ đồng bộ trên máy chủ Stalwart.
#[tokio::test(flavor = "multi_thread")]
async fn server_search_pages_past_the_sync_window_without_local_duplicates_and_opens_on_demand() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "me@company.example");
    server.deliver(mail("a@x.example", "me@company.example", "Hợp đồng mới", "new@x", "hợp đồng 2026"), &["Inbox"], at(T0 - DAY_MS));
    for i in 0..3 {
        let subject = format!("Hợp đồng cũ {i}");
        server.deliver(mail("a@x.example", "me@company.example", &subject, &format!("old{i}@x"), "hợp đồng"), &["Inbox"], at(T0 - 200 * DAY_MS));
    }
    let a = h.add("me@company.example", ProviderKind::Stalwart, &server).await;
    h.sync(a).await;
    let local = |r: QueryResult| match r {
        QueryResult::Messages { messages } => messages,
        other => panic!("{other:?}"),
    };
    let found = local(h.query(Query::Search { account: a, query: "hop dong".into(), mailbox: None }).await);
    assert_eq!(found.len(), 1, "only the 90-day window is local");

    let page = |offset| Query::SearchServer { account: a, query: "hop dong".into(), mailbox: None, page: Page { offset, limit: 2 } };
    let QueryResult::ServerHits { hits: first, .. } = h.query(page(0)).await else { panic!() };
    let QueryResult::ServerHits { hits: second, .. } = h.query(page(2)).await else { panic!() };
    let hits: Vec<_> = first.into_iter().chain(second).collect();
    assert_eq!(hits.len(), 3, "paged, and the local result is not repeated");

    let CommandResult::Message { message } = h.exec(Command::OpenServerHit { account: a, hit: hits[0].clone() }).await else { panic!() };
    let opened = h.message(a, message).unwrap();
    assert!(opened.body.is_some(), "downloaded in full");
    assert!(opened.subject.starts_with("Hợp đồng cũ"));
    assert_eq!(local(h.query(Query::Search { account: a, query: "hop dong".into(), mailbox: None }).await).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn older_pages_are_scoped_deduplicated_indexed_and_survive_sync() {
    for flavor in [Flavor::Imap, Flavor::Gmail, Flavor::Jmap] {
        let h = Harness::new();
        let addr = "me@company.example";
        let server = FakeServer::new(flavor, addr);
        let inbox = if matches!(flavor, Flavor::Jmap) { "Inbox" } else { "INBOX" };
        let sent = if matches!(flavor, Flavor::Gmail) { "[Gmail]/Sent Mail" } else { "Sent" };
        let old = at(T0 - 200 * DAY_MS);
        server.deliver(mail(addr, addr, "other", "other@x", "other"), &[sent], old);
        for i in 0..3 {
            let key = server.deliver(mail(addr, addr, &format!("Old{i}"), &format!("{i}@x"), "historicalneedle"), &[inbox], old);
            server.touch_keywords(key, &[Keyword::SEEN], &[]);
            if i == 2 && matches!(flavor, Flavor::Gmail) {
                server.add_to(key, sent);
            }
        }
        let account = h.add(addr, flavor.provider(), &server).await;
        h.sync(account).await;
        let mailbox = h.role(account, MailboxRole::Inbox);
        let page = || h.exec(Command::LoadOlder { account, mailbox, page_size: 2 });
        assert!(h.messages(account, mailbox).is_empty());
        let (first, _) = tokio::join!(page(), h.sync(account));
        assert_eq!(first, CommandResult::OlderLoaded { loaded: 2, more_on_server: true });
        assert_eq!(page().await, CommandResult::OlderLoaded { loaded: 1, more_on_server: false });
        assert_eq!(page().await, CommandResult::OlderLoaded { loaded: 0, more_on_server: false });
        h.sync(account).await;
        let stored = h.messages(account, mailbox);
        assert_eq!(stored.len(), 3);
        assert!(stored.iter().all(|m| m.body.is_some() && m.keywords.contains(&kw(Keyword::SEEN))));
        let query = Query::Search { account, query: "historicalneedle".into(), mailbox: Some(mailbox) };
        let QueryResult::Messages { messages } = h.query(query).await else { panic!() };
        assert_eq!(messages.len(), 3);
        if matches!(flavor, Flavor::Gmail) {
            let mailbox = h.role(account, MailboxRole::Sent);
            let result = h.exec(Command::LoadOlder { account, mailbox, page_size: 2 }).await;
            assert_eq!(result, CommandResult::OlderLoaded { loaded: 1, more_on_server: false });
            assert_eq!(h.messages(account, mailbox).len(), 2);
            assert_eq!(h.by_subject(account, mailbox, "Old2").id, stored.iter().find(|m| m.subject == "Old2").unwrap().id);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn first_sync_downloads_the_newest_batch_first() {
    let h = Harness::new();
    let addr = "me@company.example";
    let server = FakeServer::new(Flavor::Imap, addr);
    for i in 0..51 {
        server.deliver(mail(addr, addr, "Mail", &format!("{i}@x"), "body"), &["INBOX"], at(T0 - (51 - i) * HOUR_MS));
    }
    let account = h.add(addr, ProviderKind::GenericImap, &server).await;
    h.sync(account).await;
    let state = server.st();
    assert_eq!(state.raw_batches.iter().map(Vec::len).collect::<Vec<_>>(), [50, 1]);
    assert!(matches!(state.raw_batches[0][0], vietmail_core_types::ServerMessageRef::Imap { uid: 51, .. }));
    assert!(matches!(state.raw_batches[1][0], vietmail_core_types::ServerMessageRef::Imap { uid: 1, .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn new_mail_notifies_once_for_focused_unread_inbox_arrivals_across_restarts() {
    use vietmail_ports::NotificationKind::NewMail;
    let h = Harness::new();
    let me = "me@gmail.example";
    let server = FakeServer::new(Flavor::Gmail, me);
    let deliver = |from: &str, subject: &str, boxes: &[&str]| {
        server.deliver(mail(from, me, subject, &format!("{subject}@example.org"), "body"), boxes, at(T0))
    };
    let from = "person@example.org";
    deliver(from, "old", &["INBOX"]);
    let a = h.add(me, ProviderKind::Gmail, &server).await;
    h.sync(a).await;
    assert!(h.notes.kinds().is_empty());
    deliver(me, "mine", &["INBOX"]);
    deliver(from, "sent", &["INBOX", "[Gmail]/Sent Mail"]);
    deliver(from, "junk", &["INBOX", "[Gmail]/Spam"]);
    deliver(from, "trash", &["INBOX", "[Gmail]/Trash"]);
    let seen = deliver(from, "read", &["INBOX"]);
    server.touch_keywords(seen, &[Keyword::SEEN], &[]);
    let promo = String::from_utf8(mail("ads@example.org", me, "sale", "sale@x", "body")).unwrap()
        .replace("Subject:", "Precedence: bulk\r\nList-Unsubscribe: <https://shop.example/u>\r\nSubject:");
    server.deliver(promo.into_bytes(), &["INBOX"], at(T0));
    deliver(from, "single", &["INBOX"]);
    h.sync(a).await;
    let message = h.by_subject(a, h.role(a, MailboxRole::Inbox), "single");
    assert_eq!(h.notes.kinds(), vec![NewMail {
        count: 1, address: None, message: Some(message.id), sender: Some(from.into()), subject: Some("single".into()),
    }]);
    let inbox = h.role(a, MailboxRole::Inbox);
    let trash = h.role(a, MailboxRole::Trash);
    let id = message.id;
    h.exec(Command::ArchiveMessage { account: a, message: id }).await;
    h.sync(a).await;
    h.exec(Command::UnarchiveMessage { account: a, message: id }).await;
    h.sync(a).await;
    h.sync(a).await;
    for (from, to) in [(inbox, trash), (trash, inbox)] {
        h.exec(Command::MoveMessage { account: a, message: id, from, to }).await;
        h.sync(a).await;
        h.sync(a).await;
    }
    assert_eq!(h.notes.kinds().len(), 1, "undo must not announce a second arrival");
    let record = h.store.accounts().unwrap().remove(0);
    let h = h.restart().await;
    deliver(from, "two", &["INBOX"]);
    deliver(from, "three", &["INBOX"]);
    h.attach(record, &server).await;
    h.sync(a).await;
    h.sync(a).await;
    assert!(matches!(h.notes.kinds().as_slice(), [NewMail { count: 2, message: None, .. }]));
}
