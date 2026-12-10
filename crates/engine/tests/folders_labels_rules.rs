//! folders-labels-rules spec at the engine level: folder sync, the three label models,
//! server-side Sieve and the client-side rules fallback.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::collections::BTreeSet;

use support::{DAY_MS, FakeServer, Flavor, HOUR_MS, Harness, T0, kw, mail};
use vietmail_core_types::{ErrorCode, Keyword, MailboxRole, RuleId, ServerMailboxRef, UtcTimestamp};
use vietmail_engine::{Command, CommandResult, Query, QueryResult};
use vietmail_model::{Action, Condition, LabelTarget, MatchMode, Rule, RuleField, TextOp};
use vietmail_ports::RemoteOp;

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

fn rule(name: &str, field: RuleField, value: &str, actions: Vec<Action>, created_at: UtcTimestamp) -> Rule {
    Rule {
        id: RuleId::new(),
        name: name.into(),
        enabled: true,
        created_at,
        match_mode: MatchMode::All,
        conditions: vec![Condition { field, op: TextOp::Contains, value: value.into() }],
        actions,
    }
}

fn inbox_name(flavor: Flavor) -> &'static str {
    if flavor == Flavor::Jmap { "Inbox" } else { "INBOX" }
}

/// folders-labels-rules › Di chuyển email giữa hai thư mục trên Stalwart JMAP.
#[tokio::test(flavor = "multi_thread")]
async fn a_jmap_move_patches_only_source_and_destination_keeping_labels_added_elsewhere() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "me@company.example");
    server.add_mailbox("Dự án");
    server.add_mailbox("Ưu tiên");
    let key = server.deliver(mail("a@x.example", "me@company.example", "Spec", "s@x", "hi"), &["Inbox"], at(T0 - HOUR_MS));
    let a = h.add("me@company.example", Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    let (inbox, project) = (h.role(a, MailboxRole::Inbox), h.mailbox_named(a, "Dự án"));
    let msg = h.by_subject(a, inbox, "Spec");

    // Another device files the message under one more mailbox before this move reaches the server.
    server.add_to(key, "Ưu tiên");
    h.exec(Command::MoveMessage { account: a, message: msg.id, from: inbox, to: project }).await;
    h.sync(a).await;

    let patches: Vec<RemoteOp> = server.st().applied.clone();
    assert_eq!(patches, vec![RemoteOp::PatchMailboxes {
        target: vietmail_core_types::ServerMessageRef::Jmap { id: vietmail_core_types::JmapEmailId(format!("M{key}")) },
        add: vec![server.mailbox("Dự án")],
        remove: vec![server.mailbox("Inbox")],
    }]);
    let on_server: BTreeSet<ServerMailboxRef> = server.msg(key).unwrap().boxes.into_iter().collect();
    assert_eq!(on_server, BTreeSet::from([server.mailbox("Dự án"), server.mailbox("Ưu tiên")]), "nothing overwritten");
    h.sync(a).await;
    let local = h.message(a, msg.id).unwrap();
    assert_eq!(local.mailboxes, BTreeSet::from([project, h.mailbox_named(a, "Ưu tiên")]));
}

/// folders-labels-rules › Tạo, đổi tên và xóa thư mục đồng bộ hai chiều.
#[tokio::test(flavor = "multi_thread")]
async fn folders_are_created_renamed_moved_and_deleted_on_the_server_and_system_folders_are_protected() {
    for flavor in [Flavor::Jmap, Flavor::Imap] {
        let h = Harness::new();
        let server = FakeServer::new(flavor, "me@company.example");
        let a = h.add("me@company.example", flavor.provider(), &server).await;
        h.sync(a).await;

        let CommandResult::Mailbox { mailbox: clients } =
            h.exec(Command::CreateFolder { account: a, name: "Khách hàng".into(), parent: None }).await
        else {
            panic!()
        };
        assert!(server.st().mailboxes.iter().any(|m| m.name == "Khách hàng"), "{flavor:?}");
        h.exec(Command::RenameFolder { account: a, mailbox: clients, name: "Khách hàng 2026".into() }).await;
        assert!(server.st().mailboxes.iter().any(|m| m.name == "Khách hàng 2026"), "{flavor:?}");
        assert!(!server.st().mailboxes.iter().any(|m| m.name == "Khách hàng"), "{flavor:?}");
        assert_eq!(h.mailbox_named(a, "Khách hàng 2026"), clients, "{flavor:?}: same local folder");

        // Move under another folder.
        let CommandResult::Mailbox { mailbox: projects } =
            h.exec(Command::CreateFolder { account: a, name: "Projects".into(), parent: None }).await
        else {
            panic!()
        };
        h.exec(Command::MoveFolder { account: a, mailbox: clients, parent: Some(projects) }).await;
        let moved = h.mailboxes(a).into_iter().find(|m| m.id == clients).unwrap();
        assert_eq!(moved.parent, Some(projects), "{flavor:?}");
        if flavor == Flavor::Imap {
            assert_eq!(moved.server, Some(ServerMailboxRef::Imap { name: "Projects/Khách hàng 2026".into(), delimiter: Some('/') }));
        }
        // A folder cannot become its own descendant.
        assert!(h.try_exec(Command::MoveFolder { account: a, mailbox: projects, parent: Some(clients) }).await.is_err());

        // A synced tree matches what was done locally.
        h.sync(a).await;
        assert_eq!(h.mailboxes(a).into_iter().find(|m| m.id == clients).unwrap().parent, Some(projects), "{flavor:?}");

        // Deleting: children first, then the empty folder.
        assert!(h.try_exec(Command::DeleteFolder { account: a, mailbox: projects }).await.is_err(), "{flavor:?}");
        h.exec(Command::DeleteFolder { account: a, mailbox: clients }).await;
        assert!(!server.st().mailboxes.iter().any(|m| m.name == "Khách hàng 2026"), "{flavor:?}");
        assert!(h.mailboxes(a).iter().all(|m| m.id != clients), "{flavor:?}");

        for role in [MailboxRole::Inbox, MailboxRole::Sent, MailboxRole::Drafts, MailboxRole::Trash, MailboxRole::Junk] {
            let id = h.role(a, role);
            assert_eq!(
                h.try_exec(Command::DeleteFolder { account: a, mailbox: id }).await,
                Err(ErrorCode::SystemFolderProtected { role }),
                "{flavor:?}"
            );
            assert!(h.try_exec(Command::RenameFolder { account: a, mailbox: id, name: "x".into() }).await.is_err());
        }
        assert_eq!(server.st().mailboxes.len(), 6, "{flavor:?}: five system folders and Projects remain");
    }
}

/// folders-labels-rules › Gắn nhãn Unicode trên tài khoản Stalwart JMAP, Gmail và IMAP thường.
#[tokio::test(flavor = "multi_thread")]
async fn a_unicode_label_follows_each_accounts_label_model() {
    for flavor in [Flavor::Jmap, Flavor::Gmail, Flavor::Imap] {
        let h = Harness::new();
        let server = FakeServer::new(flavor, "me@company.example");
        let key = server.deliver(mail("a@x.example", "me@company.example", "Hợp đồng", "c@x", "hi"), &[inbox_name(flavor)], at(T0 - HOUR_MS));
        server.touch_keywords(key, &[Keyword::FLAGGED, Keyword::SEEN], &[]);
        let a = h.add("me@company.example", flavor.provider(), &server).await;
        h.sync(a).await;
        let msg = h.by_subject(a, h.role(a, MailboxRole::Inbox), "Hợp đồng");
        h.exec(Command::AddLabel { account: a, message: msg.id, label: "Quan trọng".into() }).await;
        h.sync(a).await;

        let on_server = server.msg(key).unwrap();
        assert!(on_server.keywords.iter().all(|k| k.as_str().is_ascii()), "{flavor:?}: keywords stay ASCII");
        assert!(on_server.keywords.contains(&kw(Keyword::FLAGGED)) && on_server.keywords.contains(&kw(Keyword::SEEN)), "{flavor:?}: other flags intact");
        match flavor {
            Flavor::Jmap | Flavor::Gmail => {
                let label = server.mailbox("Quan trọng");
                assert!(on_server.boxes.contains(&label), "{flavor:?}: mailboxIds / X-GM-LABELS");
                assert!(on_server.boxes.contains(&server.mailbox(inbox_name(flavor))), "{flavor:?}: still in Inbox");
                assert!(h.message(a, msg.id).unwrap().mailboxes.contains(&h.mailbox_named(a, "Quan trọng")));
            }
            Flavor::Imap => {
                assert!(on_server.keywords.contains(&kw("vm-label-quan-trong")));
                let QueryResult::LabelNames { labels } = h.query(Query::LabelNames { account: a }).await else { panic!() };
                assert_eq!(labels, vec![("vm-label-quan-trong".to_owned(), "Quan trọng".to_owned())]);
            }
        }

        h.exec(Command::RemoveLabel { account: a, message: msg.id, label: "Quan trọng".into() }).await;
        h.sync(a).await;
        let on_server = server.msg(key).unwrap();
        assert!(!on_server.keywords.contains(&kw("vm-label-quan-trong")), "{flavor:?}");
        if flavor != Flavor::Imap {
            assert!(!on_server.boxes.contains(&server.mailbox("Quan trọng")), "{flavor:?}");
        }
    }
}

/// folders-labels-rules › Tạo bộ lọc phân loại thư (Sieve, `:mailboxid`).
#[tokio::test(flavor = "multi_thread")]
async fn sieve_accounts_install_a_compiled_script_addressing_mailboxes_by_id() {
    use vietmail_model::VACATION_SCRIPT_NAME;

    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "me@company.example");
    let a = h.add("me@company.example", Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    let vacation = r#"require ["vacation"]; vacation "Out of office";"#;
    server.st().sieve.push(vietmail_ports::SieveScriptText {
        name: VACATION_SCRIPT_NAME.into(),
        active: true,
        content: vacation.into(),
    });
    let CommandResult::Mailbox { mailbox: invoices } =
        h.exec(Command::CreateFolder { account: a, name: "Hóa đơn".into(), parent: None }).await
    else {
        panic!()
    };
    let CommandResult::Mailbox { mailbox: finance } =
        h.exec(Command::CreateFolder { account: a, name: "Tài chính".into(), parent: None }).await
    else {
        panic!()
    };
    let r = rule(
        "billing",
        RuleField::From,
        "billing@vendor.com",
        vec![Action::MoveTo { mailbox: invoices }, Action::AddLabel { label: LabelTarget::Mailbox { mailbox: finance } }],
        h.clock.now(),
    );
    assert_eq!(h.exec(Command::SaveRules { account: a, rules: vec![r] }).await, CommandResult::RulesSaved { on_server: true });
    let script = server.st().installed_rules.last().cloned().unwrap();
    let ServerMailboxRef::Jmap { id: invoices_id } = server.mailbox("Hóa đơn") else { panic!() };
    assert!(script.contains(":mailboxid") && script.contains(&format!("\"{invoices_id}\"")), "{script}");
    assert!(script.contains("billing@vendor.com"));
    let scripts = server.st().sieve.clone();
    let active: Vec<_> = scripts.iter().filter(|s| s.active).collect();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].name, VACATION_SCRIPT_NAME);
    assert!(active[0].content.contains(r#"require ["vacation"];"#));
    assert!(active[0].content.contains(r#"vacation "Out of office";"#));
    assert!(active[0].content.contains("include :personal \"vietmail-rules\";"));

    // Renaming keeps the server id, so the installed rule keeps working.
    h.exec(Command::RenameFolder { account: a, mailbox: invoices, name: "Hóa đơn 2026".into() }).await;
    assert_eq!(h.mailboxes(a).into_iter().find(|m| m.id == invoices).unwrap().server, Some(ServerMailboxRef::Jmap { id: invoices_id }));
    // Sieve accounts never run the rules a second time on the client.
    server.deliver(mail("billing@vendor.com", "me@company.example", "Bill", "b@x", "hi"), &["Inbox"], at(T0 + HOUR_MS));
    h.clock.advance(2 * HOUR_MS);
    h.sync(a).await;
    assert_eq!(h.pending(a), 0);
    assert!(server.st().applied.is_empty());
}

/// folders-labels-rules › Chạy bộ lọc idempotent ở client cho tài khoản Gmail.
#[tokio::test(flavor = "multi_thread")]
async fn client_rules_run_once_on_new_inbox_mail_past_the_high_water_mark() {
    let h = Harness::new();
    let gmail = FakeServer::new(Flavor::Gmail, "me@gmail.example");
    gmail.add_mailbox("Đọc sau");
    let old = gmail.deliver(mail("news@x.example", "me@gmail.example", "[Newsletter] Tuần 47", "n47@x", "hi"), &["INBOX"], at(T0 - DAY_MS));
    let a = h.add("me@gmail.example", Flavor::Gmail.provider(), &gmail).await;
    h.sync(a).await;
    let later = h.mailbox_named(a, "Đọc sau");
    let r = rule("newsletter", RuleField::Subject, "[Newsletter]", vec![Action::MarkRead, Action::MoveTo { mailbox: later }], h.clock.now());
    assert_eq!(h.exec(Command::SaveRules { account: a, rules: vec![r.clone()] }).await, CommandResult::RulesSaved { on_server: false });
    assert_eq!(h.query(vietmail_engine::Query::Rules { account: a }).await, vietmail_engine::QueryResult::Rules { rules: vec![r.clone()] });
    // Forwarding is never automated on a client.
    let forward = Rule { actions: vec![Action::Forward { to: vietmail_core_types::EmailAddress::new("x@y.example") }], ..r };
    assert!(h.try_exec(Command::SaveRules { account: a, rules: vec![forward] }).await.is_err());

    h.clock.advance(HOUR_MS);
    let new = gmail.deliver(mail("news@x.example", "me@gmail.example", "[Newsletter] Tuần 48", "n48@x", "hi"), &["INBOX"], at(T0 + HOUR_MS));
    h.sync(a).await;
    h.sync(a).await;

    let on_server = gmail.msg(new).unwrap();
    assert_eq!(on_server.boxes, vec![gmail.mailbox("Đọc sau")], "moved through the pending-ops queue");
    assert!(on_server.keywords.contains(&kw(Keyword::SEEN)));
    let local = h.by_subject(a, later, "[Newsletter] Tuần 48");
    assert!(local.keywords.contains(&kw(Keyword::SEEN)));
    assert_eq!(h.pending(a), 0);
    // The older message is not touched retroactively.
    let untouched = gmail.msg(old).unwrap();
    assert_eq!(untouched.boxes, vec![gmail.mailbox("INBOX")]);
    assert!(untouched.keywords.is_empty());
    // Applied once: another sync does nothing more.
    let applied = gmail.st().applied.len();
    h.sync(a).await;
    assert_eq!(gmail.st().applied.len(), applied);
}
