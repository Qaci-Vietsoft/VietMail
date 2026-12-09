//! The sample mailbox, opened on the real engine and store, shows what the demo is meant to show:
//! a conversation, search without accents, every sender / link warning, blocked remote images,
//! the unsubscribe option, the blocked executable, Junk isolation, the two meeting invitations
//! and the office files for the VietSoft Suite.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use vietmail_core_types::{
    AttachmentBlockReason, ErrorCode, MailboxRole, PhishingWarning, RequiredCapability, RsvpResponse, SuiteApp, UtcTimestamp,
    dangerous_extension,
};
use vietmail_engine::{CalendarSync, Command, CommandResult, InvitationApproval, MessageView, Query, QueryResult, ThreadSort};
use vietmail_host::seed::MemorySecrets;
use vietmail_host::{Host, HostOptions};
use vietmail_net::tls::TrustAnchors;
use vietmail_ports::Page;
use vietmail_ui_egui::sample::{SAMPLE_ADDRESS, seed_if_empty};

const PAGE: Page = Page { offset: 0, limit: 100 };

async fn read(host: &Host, account: vietmail_core_types::AccountId, message: vietmail_core_types::MessageId) -> MessageView {
    match host.engine().execute(Command::ReadMessage { account, message }).await.unwrap() {
        CommandResult::Reading { view } => *view,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sample_mailbox_exercises_conversations_search_and_every_warning() {
    let dir = tempfile::tempdir().unwrap();
    let now = UtcTimestamp::from_millis(1_796_688_000_000);
    assert!(seed_if_empty(dir.path(), now).unwrap());
    let options = HostOptions {
        data_dir: dir.path().to_owned(),
        secrets: Arc::new(MemorySecrets::default()),
        crypto: None,
        trust: TrustAnchors::Platform,
        background: false,
    };
    let host = Host::open(options).await.unwrap();
    let engine = host.engine();

    let QueryResult::Accounts { accounts } = engine.query(Query::Accounts).await.unwrap() else { panic!() };
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].record.address.addr, SAMPLE_ADDRESS);
    let account = accounts[0].record.id;
    let QueryResult::Mailboxes { mailboxes } = engine.query(Query::Mailboxes { account }).await.unwrap() else { panic!() };
    let folder = |role| mailboxes.iter().find(|m| m.record.role == Some(role)).unwrap().record.id;
    let inbox = folder(MailboxRole::Inbox);

    // The Sprint 12 conversation: two Inbox messages in one thread; pinned mail first.
    let threads = match engine
        .query(Query::Threads { account, mailbox: inbox, sort: ThreadSort::DateDesc, pinned_first: true, page: PAGE })
        .await
        .unwrap()
    {
        QueryResult::Threads { threads, .. } => threads,
        other => panic!("{other:?}"),
    };
    assert!(threads[0].pinned, "pinned first: {:?}", threads[0].subject);
    let sprint = threads.iter().find(|t| t.subject.contains("Kế hoạch Sprint 12")).unwrap();
    assert_eq!(sprint.messages.len(), 2, "both Inbox replies in one conversation");

    // Search without accents.
    let QueryResult::Messages { messages: hits } =
        engine.query(Query::Search { account, query: "bao cao tai chinh".into(), mailbox: None }).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(hits.len(), 1);
    assert!(hits[0].has_attachment);

    let QueryResult::Messages { messages } = engine.query(Query::Messages { account, mailbox: inbox, page: PAGE }).await.unwrap() else { panic!() };
    let by_subject = |part: &str| messages.iter().find(|m| m.subject.contains(part)).unwrap().id;

    // Phishing: look-alike domain, address hidden in the display name, mismatched link, and the
    // disguised executable named as blocked.
    let phish = read(&host, account, by_subject("Xác nhận tài khoản")).await;
    let has = |f: fn(&PhishingWarning) -> bool| phish.warnings.iter().any(f);
    assert!(has(|w| matches!(w, PhishingWarning::HomographDomain { .. })), "{:?}", phish.warnings);
    assert!(has(|w| matches!(w, PhishingWarning::DisplayNameAddressMismatch { .. })), "{:?}", phish.warnings);
    assert!(has(|w| matches!(w, PhishingWarning::LinkDomainMismatch { .. })), "{:?}", phish.warnings);
    assert!(phish.attachments.iter().any(|a| dangerous_extension(a.as_str()) == Some("exe")), "{:?}", phish.attachments);

    // External sender, and none for the organisation's own mail.
    let external = read(&host, account, by_subject("hội thảo")).await;
    assert!(external.warnings.iter().any(|w| matches!(w, PhishingWarning::ExternalSender { .. })), "{:?}", external.warnings);
    let internal = read(&host, account, by_subject("Báo cáo tài chính")).await;
    assert!(internal.warnings.is_empty(), "{:?}", internal.warnings);

    // Newsletter: remote images blocked, unsubscribe offered.
    let news = read(&host, account, by_subject("Bản tin")).await;
    assert!(news.unsubscribe.is_some());
    let blocked = serde_json::to_string(&news.blocks).unwrap();
    assert!(blocked.contains("\"state\":\"blocked\""), "{blocked}");

    // Junk: no unsubscribe button there.
    let junk = folder(MailboxRole::Junk);
    let QueryResult::Messages { messages: spam } = engine.query(Query::Messages { account, mailbox: junk, page: PAGE }).await.unwrap() else { panic!() };
    let spam_view = read(&host, account, spam[0].id).await;
    assert!(spam_view.unsubscribe.is_none());

    // Invitations: the colleague's is trusted, the stranger's waits; neither is on a calendar.
    let invite = by_subject("Demo Sprint 12");
    let colleague = read(&host, account, invite).await.invitation.unwrap();
    assert_eq!((colleague.approval, colleague.can_respond), (InvitationApproval::Trusted, true));
    assert_eq!(colleague.event.start.utc.map(UtcTimestamp::to_rfc3339).as_deref(), Some("2026-12-11T07:00:00Z"));
    let stranger = read(&host, account, by_subject("webinar")).await.invitation.unwrap();
    assert_eq!(stranger.approval, InvitationApproval::PendingApproval);
    // Answering works offline: the reply waits in the outbox; there is no VietCalendar here.
    let CommandResult::InvitationAnswered { calendar, .. } = engine
        .execute(Command::RespondToInvitation { account, message: invite, response: RsvpResponse::Accepted })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(calendar, CalendarSync::Missing);
    assert_eq!(read(&host, account, invite).await.invitation.unwrap().answered, Some(RsvpResponse::Accepted));

    // Office files: what each would open in, the macro file blocked, and no Suite app installed.
    let report = by_subject("Báo cáo tài chính");
    let QueryResult::Attachments { attachments } = engine.query(Query::Attachments { account, message: report }).await.unwrap() else {
        panic!()
    };
    let shown: Vec<_> = attachments.iter().map(|a| (a.name.as_str().to_owned(), a.suite_app, a.blocked.clone())).collect();
    assert_eq!(
        shown,
        [
            ("bao_cao_quy_4.pdf".to_owned(), Some(SuiteApp::VietPdf), None),
            ("ke_hoach_ngan_sach_2027.docx".to_owned(), Some(SuiteApp::VietWord), None),
            ("bang_luong_cap_nhat.docx".to_owned(), None, Some(AttachmentBlockReason::MacroContent)),
        ]
    );
    assert_eq!(
        engine.execute(Command::OpenAttachment { account, message: report, index: 1 }).await,
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::SuiteApp { app: SuiteApp::VietWord } })
    );
}
