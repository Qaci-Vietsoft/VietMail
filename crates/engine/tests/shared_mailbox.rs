//! shared-mailbox spec: mounting with permissions, Send-As the group identity, and the
//! workflow keywords with precise conflict control.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::Arc;

use support::{FakeServer, Flavor, HOUR_MS, Harness, T0, kw, mail};
use vietmail_core_types::{AccountId, EmailAddress, ErrorCode, Keyword, MailboxRole, UtcTimestamp};
use vietmail_engine::{
    AccountView, Command, CommandResult, Conflict, DomainEvent, DraftContent, DraftKind, Query, QueryResult, SendSchedule,
};
use vietmail_ports::{MailStore, MailboxRights};

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

const READ_ONLY: MailboxRights = MailboxRights {
    may_read_items: true,
    may_add_items: false,
    may_remove_items: false,
    may_set_keywords: false,
    may_submit: false,
};

/// alice@ with the shared mailbox support@ granted to her (`s9`).
async fn alice_with_support(read_only: bool) -> (Harness, Arc<FakeServer>, Arc<FakeServer>, AccountId, AccountId) {
    let h = Harness::new();
    let alice = FakeServer::new(Flavor::Jmap, "alice@company.example");
    let support = FakeServer::new(Flavor::Jmap, "support@company.example");
    if read_only {
        support.st().mailboxes.iter_mut().for_each(|m| m.rights = READ_ONLY);
    }
    support.deliver(mail("khach@customer.example", "support@company.example", "Lỗi đăng nhập", "e1@cust", "Giúp tôi"), &["Inbox"], at(T0 - HOUR_MS));
    alice.add_shared("s9", "support@company.example", read_only, Arc::clone(&support));
    let a = h.add("alice@company.example", Flavor::Jmap.provider(), &alice).await;
    h.sync(a).await;
    let CommandResult::SharedMounted { accounts } = h.exec(Command::RefreshSharedMailboxes { account: a }).await else { panic!() };
    assert_eq!(accounts.len(), 1);
    let s = accounts[0];
    support.bind(Arc::clone(&h.store) as Arc<dyn MailStore>, s);
    h.sync(s).await;
    (h, alice, support, a, s)
}

async fn views(h: &Harness) -> Vec<AccountView> {
    let QueryResult::Accounts { accounts } = h.query(Query::Accounts).await else { panic!() };
    accounts
}

/// shared-mailbox › Hiển thị hộp thư dùng chung của nhóm dưới tài khoản chính.
#[tokio::test(flavor = "multi_thread")]
async fn a_granted_shared_mailbox_is_mounted_as_its_own_tree_under_the_main_account() {
    let (mut h, alice, support, a, s) = alice_with_support(false).await;
    let all = views(&h).await;
    let child = all.iter().find(|v| v.record.id == s).unwrap();
    let origin = child.record.shared.clone().unwrap();
    assert_eq!((origin.parent, origin.remote_id.as_str(), origin.read_only), (a, "s9", false));
    assert_eq!(child.record.address, EmailAddress::new("support@company.example"));
    assert_eq!(child.unread, 1, "its own unread counter");
    assert_eq!(all.iter().find(|v| v.record.id == a).unwrap().unread, 0);
    let QueryResult::Mailboxes { mailboxes } = h.query(Query::Mailboxes { account: s }).await else { panic!() };
    let inbox = mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Inbox)).unwrap();
    assert_eq!((inbox.total, inbox.unread, inbox.rights), (1, 1, MailboxRights::OWNER));
    assert!(h.mailboxes(a).iter().all(|m| !h.mailboxes(s).iter().any(|o| o.id == m.id)), "separate tree");

    // Mounted shares reconnect with the main account after a restart.
    let h2 = h.restart().await;
    let record = h2.store.accounts().unwrap().into_iter().find(|r| r.id == a).unwrap();
    h2.attach(record, &alice).await;
    support.bind(Arc::clone(&h2.store) as Arc<dyn MailStore>, s);
    support.deliver(mail("khach2@customer.example", "support@company.example", "Hóa đơn", "e2@cust", "hi"), &["Inbox"], at(T0));
    assert_eq!(h2.sync(s).await.new_messages, 1);

    // Access revoked on the server: unmounted.
    alice.st().shared.clear();
    h = h2;
    h.drain();
    let CommandResult::SharedMounted { accounts } = h.exec(Command::RefreshSharedMailboxes { account: a }).await else { panic!() };
    assert!(accounts.is_empty());
    assert!(h.drain().contains(&DomainEvent::AccountRemoved { account: s }));
    assert_eq!(views(&h).await.len(), 1);
}

/// shared-mailbox › quyền chỉ đọc → `PermissionDenied` cho mọi lệnh ghi/xóa/di chuyển.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_share_refuses_every_write_with_permission_denied() {
    let (h, _alice, support, _a, s) = alice_with_support(true).await;
    let inbox = h.role(s, MailboxRole::Inbox);
    let trash = h.role(s, MailboxRole::Trash);
    let msg = h.by_subject(s, inbox, "Lỗi đăng nhập");
    let QueryResult::Mailboxes { mailboxes } = h.query(Query::Mailboxes { account: s }).await else { panic!() };
    assert!(mailboxes.iter().all(|m| m.rights == READ_ONLY));

    // Reading works.
    assert!(matches!(h.exec(Command::LoadBody { account: s, message: msg.id }).await, CommandResult::Body { .. }));

    let refused = [
        Command::SetKeyword { account: s, message: msg.id, keyword: kw(Keyword::SEEN), set: true },
        Command::MoveMessage { account: s, message: msg.id, from: inbox, to: trash },
        Command::DeleteMessage { account: s, message: msg.id },
        Command::AddLabel { account: s, message: msg.id, label: "Gấp".into() },
        Command::SetWorkflow { account: s, message: msg.id, status: Some("open".into()), assignee: Some("alice".into()) },
        Command::CreateFolder { account: s, name: "Mới".into(), parent: None },
    ];
    for cmd in refused {
        let r = h.try_exec(cmd.clone()).await;
        assert!(matches!(r, Err(ErrorCode::PermissionDenied { .. })), "{cmd:?} → {r:?}");
    }
    // Not even a draft: the share's Drafts folder is not writable either.
    let r = h.try_exec(Command::CreateDraft { account: s, kind: DraftKind::Reply { message: msg.id, all: false } }).await;
    assert!(matches!(r, Err(ErrorCode::PermissionDenied { .. })), "{r:?}");
    assert_eq!(h.pending(s), 0, "nothing queued for the server");
    h.sync(s).await;
    assert!(support.st().applied.is_empty() && support.st().submitted.is_empty());
    assert!(support.keywords(1).is_empty());
}

/// shared-mailbox › Trả lời khách hàng từ hộp thư hỗ trợ chung.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_from_the_shared_mailbox_is_sent_as_the_group_and_filed_in_its_sent() {
    let (h, alice, support, _a, s) = alice_with_support(false).await;
    let msg = h.by_subject(s, h.role(s, MailboxRole::Inbox), "Lỗi đăng nhập");
    let CommandResult::Draft { draft } = h.exec(Command::CreateDraft { account: s, kind: DraftKind::Reply { message: msg.id, all: false } }).await else { panic!() };
    assert_eq!(draft.from, EmailAddress::new("support@company.example"));
    assert_eq!(draft.identity_id.as_deref(), Some("id-support@company.example"));
    assert_eq!(draft.content.to, vec![EmailAddress::new("khach@customer.example")]);
    let content = DraftContent { text: "Đã xử lý".into(), ..draft.content.clone() };
    h.exec(Command::UpdateDraft { account: s, draft: draft.id, content }).await;
    h.sync(s).await;
    assert_eq!(support.msgs_in("Drafts").len(), 1, "the draft lives in the shared Drafts");

    h.exec(Command::Send { account: s, draft: draft.id, schedule: SendSchedule::Now, acknowledge_no_attachment: false }).await;
    h.exec(Command::ProcessOutbox { account: s }).await;
    h.sync(s).await;
    let sent = support.st().submitted.clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].identity_id.as_deref(), Some("id-support@company.example"));
    assert_eq!(sent[0].envelope_from, EmailAddress::new("support@company.example"));
    let raw = String::from_utf8_lossy(&sent[0].raw).into_owned();
    let from = raw.lines().find(|l| l.to_ascii_lowercase().starts_with("from:")).unwrap();
    assert!(from.contains("support@company.example") && !from.contains("alice"), "{from}");
    assert!(alice.st().submitted.is_empty(), "never through the personal account");
    assert_eq!(support.msgs_in("Sent").len(), 1, "the team sees it in the shared Sent");
    assert!(support.msgs_in("Drafts").is_empty());
    assert!(support.keywords(1).contains(&Keyword::ANSWERED.to_owned()));
}

/// shared-mailbox › Hai thành viên cùng cập nhật trạng thái cùng một email.
#[tokio::test(flavor = "multi_thread")]
async fn a_concurrent_workflow_change_on_the_same_message_is_reported_never_overwritten() {
    for flavor in [Flavor::Jmap, Flavor::Imap] {
        let mut h = Harness::new();
        let server = FakeServer::new(flavor, "support@company.example");
        let inbox_name = if flavor == Flavor::Jmap { "Inbox" } else { "INBOX" };
        let e1 = server.deliver(mail("k@c.example", "support@company.example", "E1", "e1@c", "hi"), &[inbox_name], at(T0 - HOUR_MS));
        let bob = h.add("support@company.example", flavor.provider(), &server).await;
        h.sync(bob).await;
        let msg = h.by_subject(bob, h.role(bob, MailboxRole::Inbox), "E1");

        // Alice (another client) takes E1 first.
        server.touch_keywords(e1, &["vm-assignee-alice", "vm-status-open"], &[]);
        h.drain();
        let r = h.exec(Command::SetWorkflow { account: bob, message: msg.id, status: Some("open".into()), assignee: Some("bob".into()) }).await;
        let expected = Conflict::Workflow { message: msg.id, status: Some("open".into()), assignee: Some("alice".into()) };
        assert_eq!(r, CommandResult::Conflict { conflict: expected.clone() }, "{flavor:?}");
        assert!(h.drain().contains(&DomainEvent::ConflictDetected { account: bob, conflict: expected }), "{flavor:?}");
        let mut on_server = server.keywords(e1);
        on_server.sort();
        assert_eq!(on_server, vec!["vm-assignee-alice".to_owned(), "vm-status-open".to_owned()], "{flavor:?}: Alice's claim stands");
        assert!(h.message(bob, msg.id).unwrap().keywords.contains(&kw("vm-assignee-alice")), "{flavor:?}: Bob sees the latest state");

        // Bob, now up to date, may deliberately take it over (one atomic patch).
        h.exec(Command::SetWorkflow { account: bob, message: msg.id, status: Some("pending".into()), assignee: Some("bob".into()) }).await;
        let mut on_server = server.keywords(e1);
        on_server.sort();
        assert_eq!(on_server, vec!["vm-assignee-bob".to_owned(), "vm-status-pending".to_owned()], "{flavor:?}");
    }
}

/// shared-mailbox › Thư khác thay đổi trong hộp thư chung không gây xung đột giả.
#[tokio::test(flavor = "multi_thread")]
async fn changes_to_other_messages_never_raise_a_false_workflow_conflict() {
    for flavor in [Flavor::Jmap, Flavor::Imap] {
        let mut h = Harness::new();
        let server = FakeServer::new(flavor, "support@company.example");
        let inbox_name = if flavor == Flavor::Jmap { "Inbox" } else { "INBOX" };
        let e1 = server.deliver(mail("k@c.example", "support@company.example", "E1", "e1@c", "hi"), &[inbox_name], at(T0 - HOUR_MS));
        let other = server.deliver(mail("k@c.example", "support@company.example", "E0", "e0@c", "hi"), &[inbox_name], at(T0 - HOUR_MS));
        let bob = h.add("support@company.example", flavor.provider(), &server).await;
        h.sync(bob).await;
        let msg = h.by_subject(bob, h.role(bob, MailboxRole::Inbox), "E1");

        // State moves on: a new E2 arrives and someone flags another message.
        server.deliver(mail("k@c.example", "support@company.example", "E2", "e2@c", "hi"), &[inbox_name], at(T0));
        server.touch_keywords(other, &[Keyword::FLAGGED], &[]);
        h.drain();
        let r = h.exec(Command::SetWorkflow { account: bob, message: msg.id, status: Some("open".into()), assignee: Some("bob".into()) }).await;
        assert_eq!(r, CommandResult::Done, "{flavor:?}");
        assert!(!h.drain().iter().any(|e| matches!(e, DomainEvent::ConflictDetected { .. })), "{flavor:?}: no false alarm");
        let mut on_server = server.keywords(e1);
        on_server.sort();
        assert_eq!(on_server, vec!["vm-assignee-bob".to_owned(), "vm-status-open".to_owned()], "{flavor:?}");
        // Status keywords are exclusive: moving on replaces, never accumulates.
        h.exec(Command::SetWorkflow { account: bob, message: msg.id, status: Some("done".into()), assignee: None }).await;
        assert_eq!(server.keywords(e1), vec!["vm-status-done".to_owned()], "{flavor:?}");
    }
}
