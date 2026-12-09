//! email-messaging › Soạn thư kèm Direct replies to và Request read receipt: the headers go out,
//! and a request received is never answered without the user.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use support::{FakeServer, Flavor, HOUR_MS, Harness, T0, mail};
use vietmail_core_types::{AccountId, EmailAddress, Keyword, MailboxRole, MessageId, UtcTimestamp};
use vietmail_engine::{Command, CommandResult, DraftContent, DraftKind, MessageView, ReadReceiptRequest, SendSchedule};

const ME: &str = "me@company.example";

async fn setup() -> (Harness, std::sync::Arc<FakeServer>, AccountId) {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, ME);
    let a = h.add(ME, Flavor::Jmap.provider(), &server).await;
    h.sync(a).await;
    (h, server, a)
}

async fn read(h: &Harness, account: AccountId, message: MessageId) -> MessageView {
    match h.exec(Command::ReadMessage { account, message }).await {
        CommandResult::Reading { view } => *view,
        other => panic!("{other:?}"),
    }
}

fn asking(from: &str, notify: &str, subject: &str, id: &str) -> Vec<u8> {
    let raw = String::from_utf8(mail(from, ME, subject, id, "Anh xem giúp em.")).unwrap();
    raw.replacen("Subject:", &format!("Disposition-Notification-To: {notify}\r\nSubject:"), 1).into_bytes()
}

fn text(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn reply_to_and_a_receipt_request_are_written_into_the_sent_message() {
    let (h, server, a) = setup().await;
    let CommandResult::Draft { draft } = h.exec(Command::CreateDraft { account: a, kind: DraftKind::New }).await else { panic!() };
    let content = DraftContent {
        to: vec![EmailAddress::new("partner@partner.example")],
        subject: "Báo giá".into(),
        text: "Gửi anh báo giá.".into(),
        reply_to: vec![EmailAddress::new("team@company.example")],
        request_read_receipt: true,
        ..DraftContent::default()
    };
    h.exec(Command::UpdateDraft { account: a, draft: draft.id, content }).await;
    h.exec(Command::Send { account: a, draft: draft.id, schedule: SendSchedule::Now, acknowledge_no_attachment: true }).await;
    h.exec(Command::ProcessOutbox { account: a }).await;
    let sent = text(&server.st().submitted[0].raw);
    assert!(sent.contains("Reply-To: <team@company.example>") || sent.contains("Reply-To: team@company.example"), "{sent}");
    assert!(sent.contains("Disposition-Notification-To:") && sent.contains(ME), "{sent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_is_sent_only_when_the_user_says_so_and_asked_once() {
    let (h, server, a) = setup().await;
    server.deliver(asking("sender@partner.example", "sender@partner.example", "Hợp đồng", "c1@p"), &["Inbox"], UtcTimestamp::from_millis(T0 - HOUR_MS));
    server.deliver(asking("sales@partner.example", "tracker@spy.example", "Khuyến mãi", "c2@p"), &["Inbox"], UtcTimestamp::from_millis(T0 - HOUR_MS));
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let contract = h.by_subject(a, inbox, "Hợp đồng").id;
    let promo = h.by_subject(a, inbox, "Khuyến mãi").id;

    // Reading the message sends nothing: the request is only offered.
    let view = read(&h, a, contract).await;
    assert_eq!(view.read_receipt, Some(ReadReceiptRequest { to: EmailAddress::new("sender@partner.example"), differs_from_sender: false }));
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert!(server.st().submitted.is_empty());
    // A receipt to someone other than the sender is flagged.
    assert!(read(&h, a, promo).await.read_receipt.unwrap().differs_from_sender);

    h.exec(Command::SendReadReceipt { account: a, message: contract }).await;
    h.exec(Command::ProcessOutbox { account: a }).await;
    let submitted = server.st().submitted.clone();
    assert_eq!(submitted.len(), 1);
    assert_eq!(submitted[0].recipients, [EmailAddress::new("sender@partner.example")]);
    let receipt = text(&submitted[0].raw);
    assert!(receipt.contains("multipart/report") && receipt.contains("Original-Message-ID: <c1@p>"), "{receipt}");
    assert!(receipt.contains("Final-Recipient: rfc822;me@company.example"), "{receipt}");
    // Answered on every device: the keyword, and no second offer.
    let record = h.by_subject(a, inbox, "Hợp đồng");
    assert!(record.keywords.iter().any(|k| k.as_str() == Keyword::MDN_SENT));
    assert_eq!(read(&h, a, contract).await.read_receipt, None);
    assert!(h.try_exec(Command::SendReadReceipt { account: a, message: contract }).await.is_err());

    // Declining sends nothing and also ends the question.
    h.exec(Command::DeclineReadReceipt { account: a, message: promo }).await;
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 1);
    assert_eq!(read(&h, a, promo).await.read_receipt, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_receipt_is_offered_in_junk() {
    let (h, server, a) = setup().await;
    server.deliver(asking("x@spam.example", "x@spam.example", "Trúng thưởng", "j1@s"), &["Junk"], UtcTimestamp::from_millis(T0 - HOUR_MS));
    h.sync(a).await;
    let junk = h.by_subject(a, h.role(a, MailboxRole::Junk), "Trúng thưởng").id;
    assert_eq!(read(&h, a, junk).await.read_receipt, None);
}
