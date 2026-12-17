//! The sample mailbox, opened on the real engine and store, shows what the demo is meant to show:
//! a conversation, search without accents, every sender / link warning, remote image permission,
//! the unsubscribe option, the blocked executable, Junk isolation, the two meeting invitations,
//! the office files for the VietSoft Suite, the e-invoice card with its CSV export and the read
//! receipt request.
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
use vietmail_ports::{Clock, Page};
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
        spell_checker: None,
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
        .query(Query::Threads { account, mailbox: inbox, sort: ThreadSort::DateDesc, pinned_first: true, page: PAGE, focus: None })
        .await
        .unwrap()
    {
        QueryResult::Threads { threads, .. } => threads,
        other => panic!("{other:?}"),
    };
    assert!(threads[0].pinned, "pinned first: {:?}", threads[0].subject);
    let sprint = threads.iter().find(|t| t.subject.contains("Kế hoạch Sprint 12")).unwrap();
    assert_eq!(sprint.messages.len(), 2, "both Inbox replies in one conversation");

    // Focused / Other: the newsletter is in Khác, the colleagues in Ưu tiên.
    let tab = |focus| Query::Threads { account, mailbox: inbox, sort: ThreadSort::DateDesc, pinned_first: false, page: PAGE, focus: Some(focus) };
    let QueryResult::Threads { threads: other, .. } = engine.query(tab(vietmail_model::Focus::Other)).await.unwrap() else { panic!() };
    assert!(other.iter().any(|t| t.subject == "Bản tin công nghệ tháng 12"), "{other:?}");
    let QueryResult::Threads { threads: focused, .. } = engine.query(tab(vietmail_model::Focus::Focused)).await.unwrap() else { panic!() };
    assert!(focused.iter().any(|t| t.subject.contains("Kế hoạch Sprint 12")));
    assert!(focused.iter().all(|t| t.subject != "Bản tin công nghệ tháng 12"));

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

    // Ordinary newsletter: remote images wait for the user (the default asks first),
    // unsubscribe offered.
    let news = read(&host, account, by_subject("Bản tin")).await;
    assert!(news.unsubscribe.is_some());
    let blocks = serde_json::to_string(&news.blocks).unwrap();
    assert!(blocks.contains("\"state\":\"blocked\"") && !blocks.contains("remote_allowed"), "{blocks}");

    // Junk: no unsubscribe button or remote image permission.
    let junk = folder(MailboxRole::Junk);
    let QueryResult::Messages { messages: spam } = engine.query(Query::Messages { account, mailbox: junk, page: PAGE }).await.unwrap() else { panic!() };
    let spam_view = read(&host, account, spam[0].id).await;
    let spam_blocks = serde_json::to_string(&spam_view.blocks).unwrap();
    assert!(spam_blocks.contains("\"state\":\"blocked\""), "{spam_blocks}");
    assert!(!spam_blocks.contains("remote_allowed"));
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

    // E-invoice (Thông tư 78 / Nghị định 123): read from the XML attachment, exported as CSV.
    let invoice = by_subject("Hóa đơn tháng 12");
    let invoice_view = read(&host, account, invoice).await;
    assert!(invoice_view.read_receipt.is_none());
    let QueryResult::EInvoices { invoices } = engine.query(Query::EInvoices { account, message: invoice }).await.unwrap() else {
        panic!()
    };
    assert_eq!(invoices.len(), 1, "{invoices:?}");
    let summary = invoices[0].summary.as_ref().expect("the sample XML is a readable invoice");
    assert_eq!((summary.series.as_str(), summary.number.as_str(), summary.total.as_str()), ("C26TAA", "0001234", "11000000"));
    assert_eq!(summary.seller.tax_code.as_deref(), Some("0101234567"));
    let QueryResult::EInvoiceReport { text } = engine
        .query(Query::EInvoiceReport { account, messages: vec![invoice], format: vietmail_engine::ReportFormat::Csv })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(text.contains("0001234") && text.contains("11000000"), "{text}");

    // Read receipt (MDN): the banner asks before anything is sent.
    let receipt = read(&host, account, by_subject("Xác nhận đã nhận hợp đồng")).await;
    let request = receipt.read_receipt.expect("the sample asks for a read receipt");
    assert_eq!(request.to.addr, "hopdong@vietsoft-demo.example");
    assert!(!request.differs_from_sender);
}

/// What the settings window, the folder and label menus and the compose toolbar ask of the
/// engine works on the offline sample account.
#[tokio::test(flavor = "multi_thread")]
async fn the_demo_settings_labels_and_compose_actions_work_offline() {
    use vietmail_engine::{DraftKind, SecurityPolicy, SendSchedule, SignatureBlock, Signatures};
    use vietmail_model::{Action, Condition, MatchMode, Rule, RuleField, TextOp};

    let dir = tempfile::tempdir().unwrap();
    let now = UtcTimestamp::from_millis(1_796_688_000_000);
    assert!(seed_if_empty(dir.path(), now).unwrap());
    let options = HostOptions {
        data_dir: dir.path().to_owned(),
        secrets: Arc::new(MemorySecrets::default()),
        crypto: None,
        trust: TrustAnchors::Platform,
        background: false,
        spell_checker: None,
    };
    let host = Host::open(options).await.unwrap();
    let engine = host.engine();
    let QueryResult::Accounts { accounts } = engine.query(Query::Accounts).await.unwrap() else { panic!() };
    let account = accounts[0].record.id;
    let QueryResult::Mailboxes { mailboxes } = engine.query(Query::Mailboxes { account }).await.unwrap() else { panic!() };
    let archive = mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Archive)).unwrap().record.id;

    // Filters: saved on this machine (no Sieve) and read back by the settings window.
    let rule = Rule {
        id: vietmail_core_types::RuleId::new(),
        name: "Bản tin".into(),
        enabled: true,
        created_at: now,
        match_mode: MatchMode::All,
        conditions: vec![Condition { field: RuleField::Subject, op: TextOp::Contains, value: "[Newsletter]".into() }],
        actions: vec![Action::MarkRead, Action::MoveTo { mailbox: archive }],
    };
    assert_eq!(
        engine.execute(Command::SaveRules { account, rules: vec![rule.clone()] }).await.unwrap(),
        CommandResult::RulesSaved { on_server: false }
    );
    assert_eq!(engine.query(Query::Rules { account }).await.unwrap(), QueryResult::Rules { rules: vec![rule] });

    // Signatures and the organisation policy round-trip.
    let signatures = Signatures {
        new_message: Some(SignatureBlock { text: "Nguyễn Văn An\nPhòng Kỹ thuật".into(), html: String::new() }),
        reply_forward: None,
    };
    engine.execute(Command::SetSignatures { account, signatures: signatures.clone() }).await.unwrap();
    assert_eq!(engine.query(Query::Signatures { account }).await.unwrap(), QueryResult::Signatures { signatures });
    let policy = SecurityPolicy { organization_domains: vec!["vietsoft.vn".into()], authserv_id: None, ..SecurityPolicy::default() };
    engine.execute(Command::SetSecurityPolicy { account, policy: policy.clone() }).await.unwrap();
    assert_eq!(engine.query(Query::SecurityPolicy { account }).await.unwrap(), QueryResult::SecurityPolicy { policy });

    // A label on a message (plain IMAP keyword) shows its Vietnamese name.
    let QueryResult::Messages { messages } = engine
        .query(Query::Search { account, query: "bao cao tai chinh".into(), mailbox: None })
        .await
        .unwrap()
    else {
        panic!()
    };
    let report = messages[0].id;
    engine.execute(Command::AddLabel { account, message: report, label: "Tài chính".into() }).await.unwrap();
    let QueryResult::LabelNames { labels } = engine.query(Query::LabelNames { account }).await.unwrap() else { panic!() };
    assert!(labels.iter().any(|(_, name)| name == "Tài chính"), "{labels:?}");

    // Compose: a rich body, spelling needs vs-proof-vi, a scheduled send can be cancelled.
    let CommandResult::Draft { draft } = engine.execute(Command::CreateDraft { account, kind: DraftKind::New }).await.unwrap() else {
        panic!()
    };
    let mut content = draft.content.clone();
    content.to = vec![vietmail_core_types::EmailAddress::new("binh.tran@vietsoft.vn")];
    content.subject = "Lịch họp".into();
    content.text = "Kính gửi chị Bình,\n**Họp lúc 9h** tại [phòng 2](https://vietsoft.vn/p2).".into();
    content.html = Some(vietmail_ui_egui::rich::to_html(&content.text));
    engine.execute(Command::UpdateDraft { account, draft: draft.id, content }).await.unwrap();
    assert_eq!(
        engine.query(Query::SpellCheck { account, draft: draft.id }).await,
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::SpellChecker })
    );
    let at = vietmail_ports::SystemClock::new().now_utc().saturating_add_millis(24 * 3_600_000);
    let CommandResult::Outbox { item } = engine
        .execute(Command::Send { account, draft: draft.id, schedule: SendSchedule::At { send_at: at }, acknowledge_no_attachment: true })
        .await
        .unwrap()
    else {
        panic!()
    };
    // No server-side delayed send offline: this client holds it.
    assert_eq!((item.state.clone(), item.scheduled_locally), (vietmail_core_types::OutboxState::Pending { send_at: at }, true));
    engine.execute(Command::CancelScheduled { account, item: item.id }).await.unwrap();
    let QueryResult::Draft { draft: back } = engine.query(Query::Draft { account, draft: draft.id }).await.unwrap() else { panic!() };
    assert!(back.unwrap().content.html.unwrap().contains("<b>Họp lúc 9h</b>"));
}
