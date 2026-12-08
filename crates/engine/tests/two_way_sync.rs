//! email-messaging › Two-Way Synchronization (offline queue, resync, server-deleted targets,
//! Gmail dedupe, draft conflicts), push, and email-search › Server Expansion.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::collections::BTreeSet;
use std::time::Duration;

use support::{DAY_MS, FakeServer, Flavor, HOUR_MS, Harness, T0, kw, mail};
use vietmail_core_types::{EmailAddress, ErrorCode, Keyword, MailboxRole, ProviderKind, UtcTimestamp};
use vietmail_engine::{Command, CommandResult, Conflict, DomainEvent, DraftContent, DraftKind, Query, QueryResult};
use vietmail_ports::{MailStore, Page, RemoteOp};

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
