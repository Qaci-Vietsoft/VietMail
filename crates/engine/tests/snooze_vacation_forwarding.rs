//! Snooze, automatic replies (Sieve vacation) and the external forwarding alert.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use support::{DAY_MS, FakeServer, Flavor, HOUR_MS, Harness, T0, mail};
use vietmail_core_types::{ErrorCode, InputField, Keyword, MailboxRole, UtcTimestamp};
use vietmail_engine::{Command, DomainEvent, Query, QueryResult, ThreadSort};
use vietmail_ports::Page;

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

fn inbox_subjects(result: QueryResult) -> Vec<String> {
    match result {
        QueryResult::Threads { threads, .. } => threads.into_iter().map(|t| t.subject).collect(),
        other => panic!("{other:?}"),
    }
}

/// folders-labels-rules › Tạm ẩn thư tới sáng hôm sau và đánh thức đúng giờ.
#[tokio::test]
async fn a_snoozed_message_leaves_inbox_and_wakes_after_a_restart() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Imap, "an@vietsoft.example");
    server.deliver(mail("binh@vietsoft.example", "an@vietsoft.example", "Hợp đồng cần ký", "c1@x", "Anh xem giúp em."), &["INBOX"], at(T0 - 2 * HOUR_MS));
    server.deliver(mail("chi@vietsoft.example", "an@vietsoft.example", "Lịch trực Tết", "c2@x", "Lịch mới."), &["INBOX"], at(T0 - HOUR_MS));
    let a = h.add("an@vietsoft.example", Flavor::Imap.provider(), &server).await;
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let contract = h.by_subject(a, inbox, "Hợp đồng cần ký");
    let threads = || Query::Threads { account: a, mailbox: inbox, sort: ThreadSort::DateDesc, pinned_first: false, page: Page { offset: 0, limit: 50 }, focus: None };

    // A wake time in the past is refused.
    assert_eq!(
        h.try_exec(Command::Snooze { account: a, message: contract.id, wake_at: at(T0 - 1) }).await,
        Err(ErrorCode::InvalidInput { field: InputField::Schedule })
    );
    // Until 08:00 the next morning (T0 is 00:00 UTC; 08:00 ICT = 01:00 UTC + 1 day).
    let wake_at = at(T0 + DAY_MS + HOUR_MS);
    h.exec(Command::Snooze { account: a, message: contract.id, wake_at }).await;
    assert_eq!(inbox_subjects(h.query(threads()).await), ["Lịch trực Tết"]);
    let QueryResult::Snoozed { items } = h.query(Query::Snoozed { account: a }).await else { panic!() };
    assert_eq!((items.len(), items[0].message.id, items[0].wake_at), (1, contract.id, wake_at));
    // The keyword reaches the server, so other VietMail devices hide it too.
    h.sync(a).await;
    assert!(server.msgs_in("INBOX").iter().any(|m| m.keywords.iter().any(|k| k.as_str() == Keyword::SNOOZED)));

    // Closed overnight, reopened at 08:05.
    h.clock.advance(DAY_MS + HOUR_MS + 5 * 60_000);
    let mut h = h.restart().await;
    let woke: Vec<_> = h.drain().into_iter().filter(|e| matches!(e, DomainEvent::SnoozeWokeUp { .. })).collect();
    assert_eq!(woke, [DomainEvent::SnoozeWokeUp { account: a, message: contract.id }]);
    // Back on top of Inbox, unread, no longer snoozed.
    assert_eq!(inbox_subjects(h.query(threads()).await), ["Hợp đồng cần ký", "Lịch trực Tết"]);
    let back = h.message(a, contract.id).unwrap();
    assert!(!back.keywords.iter().any(|k| k.as_str() == Keyword::SNOOZED || k.as_str() == Keyword::SEEN), "{:?}", back.keywords);
    let QueryResult::Snoozed { items } = h.query(Query::Snoozed { account: a }).await else { panic!() };
    assert!(items.is_empty());
}

#[tokio::test]
async fn unsnoozing_brings_the_message_back_at_once() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "an@vietsoft.example");
    server.deliver(mail("binh@vietsoft.example", "an@vietsoft.example", "Báo giá", "q1@x", "Gửi anh."), &["Inbox"], at(T0 - HOUR_MS));
    let a = h.add("an@vietsoft.example", Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let quote = h.by_subject(a, inbox, "Báo giá");
    h.exec(Command::Snooze { account: a, message: quote.id, wake_at: at(T0 + DAY_MS) }).await;
    let QueryResult::Messages { messages } = h.query(Query::Messages { account: a, mailbox: inbox, page: Page { offset: 0, limit: 50 } }).await else {
        panic!()
    };
    assert!(messages.is_empty());
    h.exec(Command::Unsnooze { account: a, message: quote.id }).await;
    let QueryResult::Messages { messages } = h.query(Query::Messages { account: a, mailbox: inbox, page: Page { offset: 0, limit: 50 } }).await else {
        panic!()
    };
    assert_eq!(messages.len(), 1);
}

fn forward_rule(to: &str, now: UtcTimestamp) -> vietmail_model::Rule {
    vietmail_model::Rule {
        id: vietmail_core_types::RuleId::new(),
        name: "Chuyển tiếp".into(),
        enabled: true,
        created_at: now,
        match_mode: vietmail_model::MatchMode::All,
        conditions: vec![vietmail_model::Condition {
            field: vietmail_model::RuleField::Subject,
            op: vietmail_model::TextOp::Contains,
            value: "[Đối tác]".into(),
        }],
        actions: vec![vietmail_model::Action::Forward { to: vietmail_core_types::EmailAddress::new(to) }],
    }
}

/// multi-account › Bật lịch trả lời tự động nghỉ phép trên tài khoản Stalwart.
#[tokio::test]
async fn automatic_replies_are_their_own_included_script_and_never_run_on_the_client() {
    use vietmail_model::{AutoReply, RULES_SCRIPT_NAME, VACATION_SCRIPT_NAME};
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "an@company.example");
    let a = h.add("an@company.example", Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    // Existing filters first.
    let rules = vec![forward_rule("binh@company.example", h.clock.now())];
    h.exec(Command::SaveRules { account: a, rules }).await;
    let rules_script = server.st().sieve.iter().find(|s| s.name == RULES_SCRIPT_NAME).unwrap().content.clone();

    let reply = AutoReply {
        enabled: true,
        subject: "Nghỉ phép".into(),
        body: "Tôi nghỉ phép từ 20/12 đến 25/12.".into(),
        start_at: Some(at(1_797_699_600_000)),
        end_at: Some(at(1_798_214_400_000)),
        days: 1,
        internal_only: true,
    };
    h.exec(Command::SetAutoReply { account: a, reply: reply.clone() }).await;
    let st = server.st().sieve.clone();
    let vacation = &st.iter().find(|s| s.name == VACATION_SCRIPT_NAME).unwrap().content;
    assert!(vacation.contains("\"date\" \"2026-12-20\"") && vacation.contains("\"date\" \"2026-12-25\""), "{vacation}");
    assert!(vacation.contains("address :domain :is \"from\" [\"company.example\"]"), "{vacation}");
    // The rules are untouched and the active script includes both.
    assert_eq!(st.iter().find(|s| s.name == RULES_SCRIPT_NAME).unwrap().content, rules_script);
    let active: Vec<_> = st.iter().filter(|s| s.active).collect();
    assert_eq!(active.len(), 1);
    assert!(active[0].content.contains("\"vietmail-rules\"") && active[0].content.contains("\"vietmail-vacation\""));
    assert_eq!(h.query(Query::AutoReply { account: a }).await, QueryResult::AutoReply { reply: Some(reply.clone()), available: true });

    // Gmail (no Sieve): refused, never emulated by the client.
    let gmail = FakeServer::new(Flavor::Gmail, "an@gmail.example");
    let g = h.add("an@gmail.example", Flavor::Gmail.provider(), &gmail).await;
    assert_eq!(
        h.try_exec(Command::SetAutoReply { account: g, reply }).await,
        Err(ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::AutoReply })
    );
}

/// folders-labels-rules › Phát hiện quy tắc chuyển tiếp trái phép ra tên miền bên ngoài trên server.
#[tokio::test]
async fn a_redirect_added_on_the_server_raises_one_alert_and_can_be_turned_off() {
    use vietmail_core_types::ForwardingSource;
    let mut h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "nhanvien@company.example");
    let a = h.add("nhanvien@company.example", Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    assert!(h.drain().iter().all(|e| !matches!(e, DomainEvent::ExternalForwardingDetected { .. })));

    // Someone signed in to the webmail adds a redirect (beside a harmless internal one).
    server.st().sieve.push(vietmail_ports::SieveScriptText {
        name: "webmail".into(),
        active: true,
        content: "require [\"copy\"];\r\nredirect :copy \"Collector@External.Evil\";\r\nredirect \"truongphong@company.example\";\r\n".into(),
    });
    h.clock.advance(HOUR_MS);
    h.sync(a).await;
    let alerts: Vec<_> = h.drain().into_iter().filter(|e| matches!(e, DomainEvent::ExternalForwardingDetected { .. })).collect();
    assert_eq!(
        alerts,
        [DomainEvent::ExternalForwardingDetected {
            account: a,
            target_address: "collector@external.evil".into(),
            source: ForwardingSource::ServerSieve
        }]
    );
    // Raised once, kept until the user decides.
    h.clock.advance(HOUR_MS);
    h.sync(a).await;
    assert!(h.drain().iter().all(|e| !matches!(e, DomainEvent::ExternalForwardingDetected { .. })));
    let QueryResult::ForwardingAlerts { alerts } = h.query(Query::ForwardingAlerts { account: a }).await else { panic!() };
    assert_eq!(alerts.len(), 1);

    // Turned off on the server: mail stays delivered here, the internal redirect stays.
    h.exec(Command::DisableForwarding { account: a, target: "collector@external.evil".into() }).await;
    let script = server.st().sieve.iter().find(|s| s.name == "webmail").unwrap().content.clone();
    assert_eq!(vietmail_model::sieve_redirects(&script), ["truongphong@company.example"]);
    assert!(script.contains("keep;"), "{script}");
    let QueryResult::ForwardingAlerts { alerts } = h.query(Query::ForwardingAlerts { account: a }).await else { panic!() };
    assert!(alerts.is_empty());
}

#[tokio::test]
async fn a_new_forwarding_rule_outside_the_organisation_is_flagged_until_confirmed() {
    use vietmail_core_types::ForwardingSource;
    let mut h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "nhanvien@company.example");
    let a = h.add("nhanvien@company.example", Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    h.drain();
    let rules = vec![forward_rule("partner@other.example", h.clock.now())];
    h.exec(Command::SaveRules { account: a, rules: rules.clone() }).await;
    let events: Vec<_> = h.drain().into_iter().filter(|e| matches!(e, DomainEvent::ExternalForwardingDetected { .. })).collect();
    assert_eq!(
        events,
        [DomainEvent::ExternalForwardingDetected { account: a, target_address: "partner@other.example".into(), source: ForwardingSource::LocalRule }]
    );
    // The server audit knows this redirect is the user's own rule.
    h.clock.advance(HOUR_MS);
    h.sync(a).await;
    assert!(h.drain().iter().all(|e| !matches!(e, DomainEvent::ExternalForwardingDetected { .. })));

    h.exec(Command::ConfirmForwarding { account: a, target: "Partner@Other.example".into() }).await;
    h.exec(Command::SaveRules { account: a, rules }).await;
    assert!(h.drain().iter().all(|e| !matches!(e, DomainEvent::ExternalForwardingDetected { .. })));
    let QueryResult::ForwardingAlerts { alerts } = h.query(Query::ForwardingAlerts { account: a }).await else { panic!() };
    assert!(alerts.is_empty());
}
