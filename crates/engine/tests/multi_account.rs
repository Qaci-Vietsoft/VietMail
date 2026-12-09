//! multi-account spec at the engine level: isolation, capability discovery, `AuthRequired`,
//! the M365 `5.7.139` outbox behaviour and account removal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use support::{FakeServer, Flavor, HOUR_MS, Harness, T0, mail};
use vietmail_core_types::{
    ErrorCode, LabelModel, MailboxRole, OutboxState, ProviderKind, UtcTimestamp,
};
use vietmail_engine::{
    AccountStatus, Command, CommandResult, DomainEvent, DraftContent, DraftKind, Query, QueryResult, SendSchedule,
};
use vietmail_ports::{MailStore, SecretKey, SecretKind, SecretStore, SubmitError, SubmitPhase};

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

async fn accounts(h: &Harness) -> Vec<vietmail_engine::AccountView> {
    match h.query(Query::Accounts).await {
        QueryResult::Accounts { accounts } => accounts,
        other => panic!("{other:?}"),
    }
}

/// multi-account › Thêm đồng thời tài khoản Stalwart và Gmail.
#[tokio::test(flavor = "multi_thread")]
async fn stalwart_and_gmail_are_isolated_and_one_failing_never_stops_the_other() {
    let mut h = Harness::new();
    let stalwart = FakeServer::new(Flavor::Jmap, "alice@company.example");
    let gmail = FakeServer::new(Flavor::Gmail, "alice@gmail.example");
    stalwart.deliver(mail("a@x.example", "alice@company.example", "S1", "s1@x", "hi"), &["Inbox"], at(T0 - HOUR_MS));
    gmail.deliver(mail("b@y.example", "alice@gmail.example", "G1", "g1@y", "hi"), &["INBOX"], at(T0 - HOUR_MS));
    gmail.deliver(mail("c@y.example", "alice@gmail.example", "G2", "g2@y", "hi"), &["INBOX"], at(T0 - HOUR_MS));
    let s = h.add("alice@company.example", ProviderKind::Stalwart, &stalwart).await;
    let g = h.add("alice@gmail.example", ProviderKind::Gmail, &gmail).await;
    h.sync(s).await;
    h.sync(g).await;

    // Separate folder trees, capability tables and unread counters.
    let views = accounts(&h).await;
    let view = |id| views.iter().find(|v| v.record.id == id).unwrap().clone();
    assert_eq!(view(s).record.capabilities.label_model, LabelModel::JmapMultiMailbox);
    assert_eq!(view(g).record.capabilities.label_model, LabelModel::GmailLabels);
    assert_eq!((view(s).unread, view(g).unread), (1, 2));
    assert_eq!(h.messages(s, h.role(s, MailboxRole::Inbox)).len(), 1);
    assert_eq!(h.messages(g, h.role(g, MailboxRole::Inbox)).len(), 2);
    assert!(h.mailboxes(s).iter().all(|m| !h.mailboxes(g).iter().any(|o| o.id == m.id)));

    // Gmail drops off the network: its sync fails, Stalwart keeps syncing.
    gmail.st().offline = true;
    stalwart.deliver(mail("a@x.example", "alice@company.example", "S2", "s2@x", "hi"), &["Inbox"], at(T0));
    h.drain();
    assert_eq!(h.try_exec(Command::SyncNow { account: g }).await, Err(ErrorCode::NetworkUnavailable));
    assert_eq!(h.sync(s).await.new_messages, 1);
    let events = h.drain();
    assert!(events.contains(&DomainEvent::SyncFailed { account: g, error: ErrorCode::NetworkUnavailable }));
    assert!(events.iter().any(|e| matches!(e, DomainEvent::SyncCompleted { account, .. } if *account == s)));
}

/// multi-account › Tự động làm mới access token: refresh token revoked → stop retrying and
/// raise `AuthRequired` (the refresh itself is tested in `net`).
#[tokio::test(flavor = "multi_thread")]
async fn revoked_credentials_park_the_account_until_resumed() {
    let mut h = Harness::new();
    let gmail = FakeServer::new(Flavor::Gmail, "alice@gmail.example");
    let g = h.add("alice@gmail.example", ProviderKind::Gmail, &gmail).await;
    h.sync(g).await;
    gmail.st().auth_revoked = true;
    h.drain();
    assert!(matches!(h.try_exec(Command::SyncNow { account: g }).await, Err(ErrorCode::AuthRequired { .. })));
    assert!(h.drain().contains(&DomainEvent::AuthRequired { account: g }));
    assert!(h.notes.kinds().contains(&vietmail_ports::NotificationKind::AuthRequired));
    assert_eq!(accounts(&h).await[0].status, AccountStatus::AuthRequired);

    // No automatic retry reaches the server any more.
    let calls = gmail.st().calls;
    assert!(matches!(h.try_exec(Command::SyncNow { account: g }).await, Err(ErrorCode::AuthRequired { .. })));
    assert!(matches!(h.try_exec(Command::ProcessOutbox { account: g }).await, Err(ErrorCode::AuthRequired { .. })));
    assert_eq!(gmail.st().calls, calls);

    // Signed in again.
    gmail.st().auth_revoked = false;
    h.exec(Command::ResumeAccount { account: g }).await;
    h.sync(g).await;
    assert_eq!(accounts(&h).await[0].status, AccountStatus::Active);
}

/// multi-account › Tenant Microsoft 365 tắt SMTP AUTH.
#[tokio::test(flavor = "multi_thread")]
async fn m365_tenant_without_smtp_auth_keeps_the_mail_and_never_loops() {
    let h = Harness::new();
    let outlook = FakeServer::new(Flavor::Imap, "me@tenant.example");
    let a = h.add("me@tenant.example", ProviderKind::Outlook, &outlook).await;
    h.sync(a).await;
    let CommandResult::Draft { draft } = h.exec(Command::CreateDraft { account: a, kind: DraftKind::New }).await else { panic!() };
    let content = DraftContent {
        to: vec![vietmail_core_types::EmailAddress::new("you@partner.example")],
        subject: "Báo giá".into(),
        text: "Xin chào".into(),
        ..DraftContent::default()
    };
    h.exec(Command::UpdateDraft { account: a, draft: draft.id, content }).await;
    for _ in 0..3 {
        outlook.st().submit_script.push_back(Err(SubmitError { code: ErrorCode::SmtpAuthDisabledByTenant, phase: SubmitPhase::BeforeCommit }));
    }
    h.exec(Command::Send { account: a, draft: draft.id, schedule: SendSchedule::Now, acknowledge_no_attachment: false }).await;
    h.exec(Command::ProcessOutbox { account: a }).await;
    for _ in 0..5 {
        h.clock.advance(HOUR_MS);
        h.exec(Command::ProcessOutbox { account: a }).await;
    }
    assert_eq!(outlook.st().submitted.len(), 1, "no retry loop");
    let items = h.store.outbox(a).unwrap();
    assert_eq!(items.len(), 1, "the mail stays in the outbox");
    assert_eq!(items[0].state, OutboxState::FailedRetryable { reason: ErrorCode::SmtpAuthDisabledByTenant, attempts: 1 });
}

/// A transient failure is retried automatically, a bounded number of times, with backoff.
#[tokio::test(flavor = "multi_thread")]
async fn transient_send_failures_retry_with_backoff_then_wait_for_the_user() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Imap, "me@company.example");
    let a = h.add("me@company.example", ProviderKind::GenericImap, &server).await;
    h.sync(a).await;
    let CommandResult::Draft { draft } = h.exec(Command::CreateDraft { account: a, kind: DraftKind::New }).await else { panic!() };
    let content = DraftContent { to: vec![vietmail_core_types::EmailAddress::new("x@y.example")], ..DraftContent::default() };
    h.exec(Command::UpdateDraft { account: a, draft: draft.id, content }).await;
    for _ in 0..10 {
        server.st().submit_script.push_back(Err(SubmitError { code: ErrorCode::NetworkUnavailable, phase: SubmitPhase::BeforeCommit }));
    }
    h.exec(Command::Send { account: a, draft: draft.id, schedule: SendSchedule::Now, acknowledge_no_attachment: false }).await;
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert!(matches!(h.store.outbox(a).unwrap()[0].state, OutboxState::Pending { .. }), "rescheduled after backoff");
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 1, "not before the backoff elapsed");
    for _ in 0..10 {
        h.clock.advance(24 * HOUR_MS);
        h.exec(Command::ProcessOutbox { account: a }).await;
    }
    assert_eq!(server.st().submitted.len(), 5, "max_send_retries attempts, then the user decides");
    assert!(matches!(h.store.outbox(a).unwrap()[0].state, OutboxState::FailedRetryable { attempts: 5, .. }));
}

/// multi-account › Gỡ bỏ tài khoản khỏi ứng dụng.
#[tokio::test(flavor = "multi_thread")]
async fn removing_an_account_wipes_its_secrets_ram_and_optionally_its_data() {
    let mut h = Harness::new();
    let one = FakeServer::new(Flavor::Jmap, "one@company.example");
    let two = FakeServer::new(Flavor::Imap, "two@company.example");
    one.deliver(mail("a@x.example", "one@company.example", "S1", "s1@x", "hi"), &["Inbox"], at(T0));
    let a = h.add("one@company.example", ProviderKind::Stalwart, &one).await;
    let b = h.add("two@company.example", ProviderKind::GenericImap, &two).await;
    h.sync(a).await;
    for (acc, kind) in [(a, SecretKind::RefreshToken), (a, SecretKind::MasterKey), (b, SecretKind::Password)] {
        h.secrets.put(&SecretKey { account: acc, kind }, b"secret").unwrap();
    }

    h.exec(Command::RemoveAccount { account: a, purge_local_data: true }).await;
    assert!(h.drain().contains(&DomainEvent::AccountRemoved { account: a }));
    assert!(h.secrets.0.lock().unwrap().keys().all(|(acc, _)| *acc != a), "no secret of the account is left");
    assert!(h.secrets.get(&SecretKey { account: b, kind: SecretKind::Password }).unwrap().is_some(), "others untouched");
    assert!(h.store.accounts().unwrap().iter().all(|r| r.id != a), "local data purged");
    assert!(h.try_exec(Command::SyncNow { account: a }).await.is_err(), "connection dropped from RAM");

    // Keeping the local copy: credentials still go, the mail stays readable offline.
    h.exec(Command::RemoveAccount { account: b, purge_local_data: false }).await;
    assert!(h.secrets.0.lock().unwrap().is_empty());
    let views = accounts(&h).await;
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].status, AccountStatus::Offline);
}

/// The facade contract: commands, queries and events are stable serde DTOs and failures are
/// language-neutral codes (no localised text crosses the boundary).
#[test]
fn commands_queries_and_events_are_stable_serde_dtos() {
    let account = vietmail_core_types::AccountId::new();
    let cmd = Command::SyncNow { account };
    let json = serde_json::to_value(&cmd).unwrap();
    assert_eq!(json["command"], "sync_now");
    assert_eq!(serde_json::from_value::<Command>(json).unwrap(), cmd);
    let q = serde_json::to_value(Query::Accounts).unwrap();
    assert_eq!(q["kind"], "accounts");
    let event = DomainEvent::SyncFailed { account, error: ErrorCode::SmtpAuthDisabledByTenant };
    let json = serde_json::to_string(&event).unwrap();
    assert!(json.contains("\"event\":\"sync_failed\"") && json.contains("smtp_auth_disabled_by_tenant"), "{json}");
    assert_eq!(serde_json::from_str::<DomainEvent>(&json).unwrap(), event);
}
