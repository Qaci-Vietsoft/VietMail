//! compose-automation spec: signatures, templates, the outbox state machine (undo send, crash
//! recovery) and server-side scheduled send with cancellation.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::time::Duration;

use support::{DAY_MS, FakeServer, Flavor, HOUR_MS, Harness, T0, kw, mail};
use vietmail_core_types::{AccountId, DraftId, EmailAddress, Keyword, MailboxRole, OutboxState, UtcTimestamp};
use vietmail_engine::{
    Command, CommandResult, DomainEvent, Draft, DraftAttachment, DraftContent, DraftKind, Query, QueryResult,
    ReviewResolution, SendSchedule, SignatureBlock, Signatures,
};
use vietmail_ports::{MailStore, NotificationKind, OutboxItem};

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

fn sig(text: &str) -> SignatureBlock {
    SignatureBlock { text: text.into(), html: format!("<p>{text}</p>") }
}

async fn create(h: &Harness, account: AccountId, kind: DraftKind) -> Draft {
    match h.exec(Command::CreateDraft { account, kind }).await {
        CommandResult::Draft { draft } => *draft,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_draft_and_attachment_survive_restart_and_undo_without_duplicate_queueing() {
    let (h, server, account) = setup(Flavor::Imap, "me@company.example").await;
    let id = create(&h, account, DraftKind::New).await.id;
    let data = "Báo cáo quý IV\r\nĐã duyệt.".as_bytes();
    let CommandResult::Attachment { blob } = h.exec(Command::PutAttachment { account, data: data.to_vec() }).await
    else {
        panic!("attachment not saved");
    };
    let content = DraftContent {
        to: vec![EmailAddress::new("to@company.example")],
        cc: vec![EmailAddress::new("cc@company.example")],
        bcc: vec![EmailAddress::new("bcc@company.example")],
        subject: "Thông báo cuối năm".into(),
        text: "Mời anh chị đọc báo cáo đính kèm.".into(),
        attachments: vec![DraftAttachment {
            filename: "Báo cáo quý IV.txt".into(),
            content_type: "text/plain".into(),
            blob: blob.clone(),
        }],
        ..DraftContent::default()
    };
    h.exec(Command::UpdateDraft { account, draft: id, content: content.clone() }).await;
    let h = h.restart().await;
    assert_eq!(draft(&h, account, id).await.unwrap().content, content);
    assert_eq!(h.store.read_blob(account, &blob).unwrap(), data);
    let record = h.store.accounts().unwrap().into_iter().find(|r| r.id == account).unwrap();
    h.attach(record, &server).await;
    let item = send(&h, account, id, SendSchedule::UndoWindow { seconds: 30 }).await;
    let h = h.restart().await;
    let record = h.store.accounts().unwrap().into_iter().find(|r| r.id == account).unwrap();
    h.attach(record, &server).await;
    let duplicate = Command::Send { account, draft: id, schedule: SendSchedule::Now, acknowledge_no_attachment: false };
    assert!(matches!(h.try_exec(duplicate).await, Err(vietmail_core_types::ErrorCode::InvalidTransition { .. })));
    assert_eq!(h.store.outbox(account).unwrap().len(), 1);
    h.exec(Command::UndoSend { account, item: item.id }).await;
    assert_eq!(draft(&h, account, id).await.unwrap().content, content);
    assert_eq!(h.store.read_blob(account, &blob).unwrap(), data);
    assert!(h.store.outbox(account).unwrap().is_empty());
    assert!(server.st().submitted.is_empty());
}

/// A new draft with a recipient, ready to send.
async fn ready(h: &Harness, account: AccountId, subject: &str) -> DraftId {
    let draft = create(h, account, DraftKind::New).await;
    let content = DraftContent {
        to: vec![EmailAddress::new("partner@other.example")],
        subject: subject.into(),
        text: "body".into(),
        ..DraftContent::default()
    };
    h.exec(Command::UpdateDraft { account, draft: draft.id, content }).await;
    draft.id
}

async fn send(h: &Harness, account: AccountId, draft: DraftId, schedule: SendSchedule) -> OutboxItem {
    match h.exec(Command::Send { account, draft, schedule, acknowledge_no_attachment: false }).await {
        CommandResult::Outbox { item } => *item,
        other => panic!("{other:?}"),
    }
}

async fn draft(h: &Harness, account: AccountId, id: DraftId) -> Option<Draft> {
    match h.query(Query::Draft { account, draft: id }).await {
        QueryResult::Draft { draft } => draft,
        other => panic!("{other:?}"),
    }
}

async fn setup(flavor: Flavor, address: &str) -> (Harness, std::sync::Arc<FakeServer>, AccountId) {
    let h = Harness::new();
    let server = FakeServer::new(flavor, address);
    let a = h.add(address, flavor.provider(), &server).await;
    h.sync(a).await;
    (h, server, a)
}

/// compose-automation › Tự động chèn chữ ký theo tài khoản và loại thao tác.
#[tokio::test(flavor = "multi_thread")]
async fn the_signature_follows_the_action_and_the_sending_account_unless_edited() {
    let h = Harness::new();
    let work = FakeServer::new(Flavor::Jmap, "work@company.example");
    let home = FakeServer::new(Flavor::Imap, "me@home.example");
    work.deliver(mail("boss@company.example", "work@company.example", "Kế hoạch", "plan@c", "hi"), &["Inbox"], at(T0 - HOUR_MS));
    let w = h.add("work@company.example", Flavor::Jmap.provider(), &work).await;
    let p = h.add("me@home.example", Flavor::Imap.provider(), &home).await;
    h.sync(w).await;
    h.sync(p).await;
    h.exec(Command::SetSignatures { account: w, signatures: Signatures { new_message: Some(sig("A")), reply_forward: Some(sig("B")) } }).await;
    h.exec(Command::SetSignatures { account: p, signatures: Signatures { new_message: Some(sig("C")), reply_forward: Some(sig("D")) } }).await;
    let original = h.by_subject(w, h.role(w, MailboxRole::Inbox), "Kế hoạch");

    assert_eq!(create(&h, w, DraftKind::New).await.content.signature, Some(sig("A")));
    let reply = create(&h, w, DraftKind::Reply { message: original.id, all: false }).await;
    assert_eq!(reply.content.signature, Some(sig("B")));
    let forward = create(&h, w, DraftKind::Forward { message: original.id, as_attachment: false }).await;
    assert_eq!(forward.content.signature, Some(sig("B")));

    // From changed to another account with the signature untouched: it is swapped.
    let CommandResult::Draft { draft: moved } = h.exec(Command::ChangeDraftFrom { account: w, draft: reply.id, to_account: p }).await else { panic!() };
    assert_eq!(moved.account, p);
    assert_eq!(moved.from, EmailAddress::new("me@home.example"));
    assert_eq!(moved.content.signature, Some(sig("D")));
    assert!(draft(&h, w, reply.id).await.is_none(), "no longer under the old account");

    // An edited signature is the user's text: it stays.
    let mut content = forward.content.clone();
    content.signature = Some(sig("Thân, Nam"));
    h.exec(Command::UpdateDraft { account: w, draft: forward.id, content }).await;
    let CommandResult::Draft { draft: kept } = h.exec(Command::ChangeDraftFrom { account: w, draft: forward.id, to_account: p }).await else { panic!() };
    assert_eq!(kept.content.signature, Some(sig("Thân, Nam")));
}

/// compose-automation › Chưa đặt chữ ký trả lời: thư trả lời và chuyển tiếp dùng chữ ký thư mới.
#[tokio::test(flavor = "multi_thread")]
async fn replies_fall_back_to_the_new_message_signature() {
    let (h, server, a) = setup(Flavor::Jmap, "me@company.example").await;
    server.deliver(mail("boss@company.example", "me@company.example", "Lịch họp", "lh@c", "Họp lúc 9h"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    h.exec(Command::SetSignatures { account: a, signatures: Signatures { new_message: Some(sig("Nam")), reply_forward: None } }).await;
    let original = h.by_subject(a, h.role(a, MailboxRole::Inbox), "Lịch họp");
    let reply = create(&h, a, DraftKind::Reply { message: original.id, all: false }).await;
    assert_eq!(reply.content.signature, Some(sig("Nam")));
    let forward = create(&h, a, DraftKind::Forward { message: original.id, as_attachment: false }).await;
    assert_eq!(forward.content.signature, Some(sig("Nam")));
    h.exec(Command::SetSignatures { account: a, signatures: Signatures { new_message: None, reply_forward: None } }).await;
    let none = create(&h, a, DraftKind::Reply { message: original.id, all: false }).await;
    assert_eq!(none.content.signature, None);
}

/// compose-automation › Đồng bộ chữ ký mặc định lên Stalwart.
#[tokio::test(flavor = "multi_thread")]
async fn the_default_signature_pair_is_pushed_through_identity_set() {
    let (h, server, a) = setup(Flavor::Jmap, "work@company.example").await;
    let saved = h.exec(Command::SetSignatures { account: a, signatures: Signatures { new_message: Some(sig("A")), reply_forward: Some(sig("B")) } }).await;
    assert_eq!(saved, CommandResult::SignaturesSaved { pushed: true });
    assert_eq!(server.st().signatures, vec![("id-work@company.example".into(), "A".into(), "<p>A</p>".into())]);
    let QueryResult::Signatures { signatures } = h.query(Query::Signatures { account: a }).await else { panic!() };
    assert_eq!(signatures.reply_forward, Some(sig("B")), "the reply pair stays local");

    // Without JMAP Identity, the signatures are local only.
    let (h, _, b) = setup(Flavor::Imap, "me@home.example").await;
    let saved = h.exec(Command::SetSignatures { account: b, signatures: Signatures { new_message: Some(sig("C")), reply_forward: None } }).await;
    assert_eq!(saved, CommandResult::SignaturesSaved { pushed: false });
}

/// compose-automation › Tạo thư mới từ một mẫu thư đã lưu.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_from_a_template_copies_it_and_leaves_the_template_untouched() {
    let (h, server, a) = setup(Flavor::Jmap, "sales@company.example").await;
    let CommandResult::Attachment { blob } = h.exec(Command::PutAttachment { account: a, data: b"bang-gia-2026".to_vec() }).await else { panic!() };
    let content = DraftContent {
        subject: "Báo giá chuẩn".into(),
        text: "Kính gửi Quý khách, xin gửi báo giá.".into(),
        attachments: vec![DraftAttachment { filename: "bang-gia.pdf".into(), content_type: "application/pdf".into(), blob }],
        ..DraftContent::default()
    };
    h.exec(Command::SaveTemplate { account: a, content }).await;
    h.sync(a).await;
    assert_eq!(server.msgs_in("Templates").len(), 1, "synced through the Templates folder");

    let QueryResult::Messages { messages } = h.query(Query::Templates { account: a }).await else { panic!() };
    let template = messages.into_iter().find(|m| m.subject == "Báo giá chuẩn").unwrap();
    let new = create(&h, a, DraftKind::FromTemplate { template: template.id }).await;
    assert_eq!(new.content.subject, "Báo giá chuẩn");
    assert!(new.content.text.contains("xin gửi báo giá"));
    assert_eq!(new.content.attachments.len(), 1);
    assert_eq!(new.content.attachments[0].filename, "bang-gia.pdf");

    let mut edited = new.content.clone();
    edited.subject = "Báo giá cho ACME".into();
    h.exec(Command::UpdateDraft { account: a, draft: new.id, content: edited }).await;
    h.sync(a).await;
    let after = h.message(a, template.id).unwrap();
    assert_eq!(after.subject, "Báo giá chuẩn");
    assert_eq!(after.body, template.body, "the template's content is unchanged");
    assert_eq!(server.msgs_in("Templates").len(), 1);
}

/// compose-automation › Hoàn tác gửi trong cửa sổ trễ ở client.
#[tokio::test(flavor = "multi_thread")]
async fn undo_send_within_the_window_returns_the_draft_and_transmits_nothing() {
    let (h, server, a) = setup(Flavor::Jmap, "me@company.example").await;
    let id = ready(&h, a, "Oops").await;
    for bad in [4, 31] {
        assert!(h.try_exec(Command::Send { account: a, draft: id, schedule: SendSchedule::UndoWindow { seconds: bad }, acknowledge_no_attachment: false }).await.is_err());
    }
    let item = send(&h, a, id, SendSchedule::UndoWindow { seconds: 15 }).await;
    assert_eq!(item.state, OutboxState::Pending { send_at: at(T0 + 15_000) });
    h.clock.advance(5_000);
    h.exec(Command::ProcessOutbox { account: a }).await;
    h.exec(Command::UndoSend { account: a, item: item.id }).await;
    assert!(h.store.outbox(a).unwrap().is_empty());
    let back = draft(&h, a, id).await.unwrap();
    assert_eq!(back.outbox, None, "a Draft again");
    h.clock.advance(60_000);
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert!(server.st().submitted.is_empty(), "never transmitted");

    // Once the window has passed it goes, and can no longer be withdrawn.
    let item = send(&h, a, id, SendSchedule::UndoWindow { seconds: 5 }).await;
    h.clock.advance(5_000);
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 1);
    assert!(h.try_exec(Command::UndoSend { account: a, item: item.id }).await.is_err());
    assert!(draft(&h, a, id).await.is_none(), "sent: the draft is gone");
}

/// compose-automation › Ứng dụng tắt đột ngột khi thư đang ở trạng thái Pending.
#[tokio::test(flavor = "multi_thread")]
async fn a_pending_item_survives_a_crash_and_goes_out_when_due() {
    let (h, server, a) = setup(Flavor::Imap, "me@company.example").await;
    let id = ready(&h, a, "Later").await;
    let item = send(&h, a, id, SendSchedule::UndoWindow { seconds: 30 }).await;

    let h = h.restart().await;
    let record = h.store.accounts().unwrap().into_iter().find(|r| r.id == a).unwrap();
    h.attach(record, &server).await;
    let items = h.store.outbox(a).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, OutboxState::Pending { send_at: at(T0 + 30_000) });
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert!(server.st().submitted.is_empty(), "not before send_at");
    h.clock.advance(31_000);
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 1);
    assert!(h.store.outbox(a).unwrap().iter().all(|i| i.id != item.id));
}

/// compose-automation › Ứng dụng tắt đột ngột sau khi đã ghi trạng thái Dispatching.
#[tokio::test(flavor = "multi_thread")]
async fn an_item_caught_dispatching_by_a_crash_waits_for_review_and_is_never_resent_or_dropped() {
    let (h, server, a) = setup(Flavor::Imap, "me@company.example").await;
    let id = ready(&h, a, "Uncertain").await;
    let item = send(&h, a, id, SendSchedule::Now).await;
    server.st().hang_submit = true;
    // The connection hangs mid-send; the application is then killed.
    let stuck = tokio::time::timeout(Duration::from_millis(300), h.engine.execute(Command::ProcessOutbox { account: a })).await;
    assert!(stuck.is_err());
    assert!(matches!(h.store.outbox(a).unwrap()[0].state, OutboxState::Dispatching { .. }), "durable before transmitting");

    server.st().hang_submit = false;
    let mut h = h.restart().await;
    let record = h.store.accounts().unwrap().into_iter().find(|r| r.id == a).unwrap();
    h.attach(record, &server).await;
    let items = h.store.outbox(a).unwrap();
    assert_eq!(items.len(), 1, "never dropped");
    assert!(matches!(items[0].state, OutboxState::UncertainNeedsReview { .. }));
    assert!(h.drain().contains(&DomainEvent::OutboxNeedsReview { account: a, item: item.id }));
    assert!(h.notes.kinds().contains(&NotificationKind::OutboxNeedsReview));
    for _ in 0..3 {
        h.clock.advance(DAY_MS);
        h.exec(Command::ProcessOutbox { account: a }).await;
    }
    assert_eq!(server.st().submitted.len(), 1, "never resent automatically");

    // The user checked the recipient's copy: it did arrive.
    h.exec(Command::ResolveReview { account: a, item: item.id, resolution: ReviewResolution::Delivered }).await;
    assert!(h.store.outbox(a).unwrap().is_empty());
    assert_eq!(server.st().submitted.len(), 1);
}

/// The user may also decide to send an uncertain item again, explicitly.
#[tokio::test(flavor = "multi_thread")]
async fn an_uncertain_send_is_retried_only_on_the_users_word() {
    let (h, server, a) = setup(Flavor::Imap, "me@company.example").await;
    let id = ready(&h, a, "Again").await;
    let item = send(&h, a, id, SendSchedule::Now).await;
    server.st().submit_script.push_back(Err(vietmail_ports::SubmitError {
        code: vietmail_core_types::ErrorCode::NetworkUnavailable,
        phase: vietmail_ports::SubmitPhase::AfterTransmissionStarted,
    }));
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert!(matches!(h.store.outbox(a).unwrap()[0].state, OutboxState::UncertainNeedsReview { .. }));
    h.exec(Command::ResolveReview { account: a, item: item.id, resolution: ReviewResolution::SendAgain }).await;
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 2);
    assert!(h.store.outbox(a).unwrap().is_empty());
}

/// compose-automation › Hẹn giờ gửi dài hạn và hủy lịch gửi trên tài khoản Stalwart.
#[tokio::test(flavor = "multi_thread")]
async fn stalwart_holds_a_scheduled_send_which_can_be_cancelled_before_release() {
    let (h, server, a) = setup(Flavor::Jmap, "me@company.example").await;
    let tomorrow_8am = at(T0 + DAY_MS + HOUR_MS); // 08:00 ICT the next day
    let id = ready(&h, a, "Sáng mai").await;
    let item = send(&h, a, id, SendSchedule::At { send_at: tomorrow_8am }).await;
    assert!(!item.scheduled_locally);
    h.exec(Command::ProcessOutbox { account: a }).await;
    let submitted = server.st().submitted.clone();
    assert_eq!(submitted.len(), 1, "handed to the server now");
    assert_eq!(submitted[0].send_at, Some(tomorrow_8am), "with the release time");
    assert!(h.store.outbox(a).unwrap().is_empty(), "the server holds it, even with this client off");
    assert_eq!(draft(&h, a, id).await.unwrap().outbox, Some(item.id), "kept until released, to allow cancelling");

    h.clock.advance(HOUR_MS);
    h.exec(Command::CancelScheduled { account: a, item: item.id }).await;
    assert_eq!(server.st().cancelled, vec!["sub-1".to_owned()]);
    let back = draft(&h, a, id).await.unwrap();
    assert_eq!(back.outbox, None, "a Draft again");

    // Not cancelled: after release the draft goes away by itself.
    let item = send(&h, a, id, SendSchedule::At { send_at: at(T0 + 2 * DAY_MS) }).await;
    h.exec(Command::ProcessOutbox { account: a }).await;
    h.clock.advance(2 * DAY_MS);
    h.sync(a).await;
    assert!(draft(&h, a, id).await.is_none());
    assert!(h.try_exec(Command::CancelScheduled { account: a, item: item.id }).await.is_err(), "too late to cancel");
}

/// Beyond the server's limit, or without server support: the local outbox holds it.
#[tokio::test(flavor = "multi_thread")]
async fn scheduled_sends_fall_back_to_the_local_outbox_and_cancel_locally() {
    for (flavor, delay) in [(Flavor::Jmap, 8 * DAY_MS), (Flavor::Imap, DAY_MS)] {
        let (h, server, a) = setup(flavor, "me@company.example").await;
        let id = ready(&h, a, "Xa").await;
        let send_at = at(T0 + delay);
        let item = send(&h, a, id, SendSchedule::At { send_at }).await;
        assert!(item.scheduled_locally, "{flavor:?}");
        assert_eq!(item.state, OutboxState::Pending { send_at });
        h.exec(Command::ProcessOutbox { account: a }).await;
        assert!(server.st().submitted.is_empty(), "{flavor:?}");
        h.exec(Command::CancelScheduled { account: a, item: item.id }).await;
        assert!(h.store.outbox(a).unwrap().is_empty());
        assert_eq!(draft(&h, a, id).await.unwrap().outbox, None);
        h.clock.advance(delay + 1);
        h.exec(Command::ProcessOutbox { account: a }).await;
        assert!(server.st().submitted.is_empty(), "{flavor:?}: cancelled means never sent");
    }
}

/// Gmail (no server-held send): a send scheduled while VietMail is closed at its time goes out
/// exactly once when VietMail opens again, and the user is told it went late.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_send_missed_while_closed_goes_out_once_on_reopen_and_says_so() {
    let (h, server, a) = setup(Flavor::Imap, "me@gmail.com").await;
    let id = ready(&h, a, "Báo cáo tuần").await;
    let send_at = at(T0 + HOUR_MS);
    let item = send(&h, a, id, SendSchedule::At { send_at }).await;
    assert!(item.scheduled_locally, "the server cannot hold it: VietMail does");

    // VietMail is closed; it opens again a day after the scheduled time.
    h.clock.advance(DAY_MS);
    let h = h.restart().await;
    let record = h.store.accounts().unwrap().into_iter().find(|r| r.id == a).unwrap();
    h.attach(record, &server).await;
    assert_eq!(h.store.outbox(a).unwrap().len(), 1, "kept while closed, never lost");

    // Several outbox passes (worker tick, a sync kick, a second start-up pass) run at once.
    let pass = || h.try_exec(Command::ProcessOutbox { account: a });
    let (one, two, three) = tokio::join!(pass(), pass(), pass());
    for r in [one, two, three] {
        r.unwrap();
    }
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 1, "sent exactly once");
    assert!(h.store.outbox(a).unwrap().is_empty());
    assert!(draft(&h, a, id).await.is_none(), "sent: the draft is gone");
    let late: Vec<_> =
        h.notes.kinds().into_iter().filter(|k| matches!(k, NotificationKind::ScheduledSentLate { .. })).collect();
    assert_eq!(
        late,
        [NotificationKind::ScheduledSentLate { subject: Some("Báo cáo tuần".into()), scheduled_for: send_at }],
        "told once that it went late"
    );

    // Another restart sends nothing more.
    let h = h.restart().await;
    let record = h.store.accounts().unwrap().into_iter().find(|r| r.id == a).unwrap();
    h.attach(record, &server).await;
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 1);
}

/// A scheduled send VietMail holds and sends on time carries no "late" notice.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_send_on_time_has_no_late_notice() {
    let (h, server, a) = setup(Flavor::Imap, "me@gmail.com").await;
    let id = ready(&h, a, "Đúng giờ").await;
    send(&h, a, id, SendSchedule::At { send_at: at(T0 + HOUR_MS) }).await;
    h.clock.advance(HOUR_MS + 1_000);
    h.exec(Command::ProcessOutbox { account: a }).await;
    assert_eq!(server.st().submitted.len(), 1);
    assert!(!h.notes.kinds().iter().any(|k| matches!(k, NotificationKind::ScheduledSentLate { .. })));
}

/// Replying / forwarding flags the original `$answered` / `$forwarded` once sent.
#[tokio::test(flavor = "multi_thread")]
async fn sending_a_reply_or_forward_flags_the_original() {
    let (h, server, a) = setup(Flavor::Jmap, "me@company.example").await;
    let k1 = server.deliver(mail("x@other.example", "me@company.example", "Q1", "q1@o", "hi"), &["Inbox"], at(T0));
    let k2 = server.deliver(mail("y@other.example", "me@company.example", "Q2", "q2@o", "hi"), &["Inbox"], at(T0));
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    for kind in [
        DraftKind::Reply { message: h.by_subject(a, inbox, "Q1").id, all: false },
        DraftKind::Forward { message: h.by_subject(a, inbox, "Q2").id, as_attachment: true },
    ] {
        let d = create(&h, a, kind).await;
        let mut content = d.content.clone();
        if content.to.is_empty() {
            content.to = vec![EmailAddress::new("z@other.example")];
        }
        h.exec(Command::UpdateDraft { account: a, draft: d.id, content }).await;
        send(&h, a, d.id, SendSchedule::Now).await;
        h.exec(Command::ProcessOutbox { account: a }).await;
    }
    h.sync(a).await;
    assert!(server.keywords(k1).contains(&Keyword::ANSWERED.to_owned()));
    assert!(server.keywords(k2).contains(&Keyword::FORWARDED.to_owned()));
    assert!(h.by_subject(a, inbox, "Q1").keywords.contains(&kw(Keyword::ANSWERED)));
}

/// ai-and-mcp › Agent bên ngoài tạo bản nháp trả lời qua MCP: the engine side of the mark.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_draft_keeps_its_mark_through_edits_and_a_user_draft_has_none() {
    let (h, server, a) = setup(Flavor::Jmap, "an@company.edu.vn").await;
    server.deliver(
        mail("binh@company.edu.vn", "an@company.edu.vn", "Lich hop", "lich@x", "Họp lúc 9 giờ thứ Năm nhé."),
        &["Inbox"],
        at(T0 - HOUR_MS),
    );
    h.sync(a).await;
    let original = h.by_subject(a, h.role(a, MailboxRole::Inbox), "Lich hop").id;
    assert_eq!(
        h.query(Query::MessageText { account: a, message: original }).await,
        QueryResult::MessageText { text: Some("Họp lúc 9 giờ thứ Năm nhé.\r\n".into()) }
    );

    let CommandResult::Draft { draft: agent } =
        h.exec(Command::CreateAgentDraft { account: a, kind: DraftKind::Reply { message: original, all: false } }).await
    else {
        panic!()
    };
    assert!(agent.created_by_agent);
    let content = DraftContent { text: "Em xác nhận tham dự.".into(), ..agent.content.clone() };
    h.exec(Command::UpdateDraft { account: a, draft: agent.id, content }).await;
    let stored = draft(&h, a, agent.id).await.unwrap();
    assert!(stored.created_by_agent && stored.content.text == "Em xác nhận tham dự.", "edits keep the mark");
    assert!(stored.message.is_some(), "saved in Drafts for the user to review");

    assert!(!create(&h, a, DraftKind::New).await.created_by_agent, "a user's own draft is not marked");
}

fn header<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    raw.lines().take_while(|l| !l.is_empty()).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// Gmail merges messages sharing a `Message-ID`: the sent message must not reuse the id of the
/// copy uploaded to `Drafts`, or it folds into the draft and never shows in `Sent`. Cc and Bcc
/// are in the envelope; Bcc stays out of the headers.
#[tokio::test(flavor = "multi_thread")]
async fn a_sent_draft_gets_its_own_message_id_and_reaches_cc_and_bcc() {
    let (h, server, a) = setup(Flavor::Gmail, "me@gmail.example").await;
    let d = create(&h, a, DraftKind::New).await;
    let content = DraftContent {
        to: vec![EmailAddress::new("a@gmail.example")],
        cc: vec![EmailAddress::new("c@gmail.example")],
        bcc: vec![EmailAddress::new("hidden@gmail.example")],
        subject: "Cc và Bcc".into(),
        text: "body".into(),
        ..DraftContent::default()
    };
    h.exec(Command::UpdateDraft { account: a, draft: d.id, content }).await;
    h.sync(a).await;
    send(&h, a, d.id, SendSchedule::Now).await;
    h.exec(Command::ProcessOutbox { account: a }).await;

    let submitted = server.st().submitted.clone();
    assert_eq!(submitted.len(), 1);
    let request = &submitted[0];
    let rcpts: Vec<&str> = request.recipients.iter().map(|r| r.addr.as_str()).collect();
    assert_eq!(rcpts, ["a@gmail.example", "c@gmail.example", "hidden@gmail.example"]);
    let raw = String::from_utf8_lossy(&request.raw).replace("\r\n", "\n");
    assert!(header(&raw, "Cc").is_some_and(|v| v.contains("c@gmail.example")));
    assert!(header(&raw, "Bcc").is_none() && !raw.contains("hidden@gmail.example"), "Bcc never in the headers");
    let sent_id = header(&raw, "Message-ID").unwrap().trim_matches(['<', '>']);
    assert_ne!(sent_id, d.message_id, "the sent message must not share the draft's Message-ID");
    assert!(draft(&h, a, d.id).await.is_none(), "the draft is gone once sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn transient_outbox_failures_auto_send_when_network_returns_without_touching_uncertain_or_permanent() {
    use vietmail_core_types::{ErrorCode, Protocol};
    use vietmail_ports::{Clock, SubmitError, SubmitPhase};

    let (h, server, a) = setup(Flavor::Imap, "me@company.example").await;

    // 1) Transient failure parked in FailedRetryable after exhausting max_send_retries.
    let parked = ready(&h, a, "Offline parked").await;
    let parked_item = send(&h, a, parked, SendSchedule::Now).await;
    for _ in 0..5 {
        server.st().submit_script.push_back(Err(SubmitError {
            code: ErrorCode::NetworkUnavailable,
            phase: SubmitPhase::BeforeCommit,
        }));
        h.clock.advance(24 * HOUR_MS);
        h.exec(Command::ProcessOutbox { account: a }).await;
    }
    let parked_state = h.store.outbox(a).unwrap().into_iter().find(|i| i.id == parked_item.id).unwrap().state;
    assert!(matches!(parked_state, OutboxState::FailedRetryable { reason: ErrorCode::NetworkUnavailable, attempts: 5 }));

    // 2) Transient failure currently backed off in Pending (send_at in the future).
    let backed_off = ready(&h, a, "Offline backoff").await;
    let backed_off_item = send(&h, a, backed_off, SendSchedule::Now).await;
    server.st().submit_script.push_back(Err(SubmitError {
        code: ErrorCode::NetworkUnavailable,
        phase: SubmitPhase::BeforeCommit,
    }));
    h.exec(Command::ProcessOutbox { account: a }).await;
    let backoff_state = h.store.outbox(a).unwrap().into_iter().find(|i| i.id == backed_off_item.id).unwrap().state;
    assert!(matches!(backoff_state, OutboxState::Pending { send_at } if send_at > h.clock.now_utc()));

    // 3) Permanent failure, 4) uncertain send, and 5) active 5-second undo window.
    let permanent = ready(&h, a, "Bad recipient").await;
    let perm_item = send(&h, a, permanent, SendSchedule::Now).await;
    server.st().submit_script.push_back(Err(SubmitError {
        code: ErrorCode::ServerRejected { protocol: Protocol::Smtp },
        phase: SubmitPhase::BeforeCommit,
    }));
    h.exec(Command::ProcessOutbox { account: a }).await;

    let uncertain = ready(&h, a, "Uncertain").await;
    let unc_item = send(&h, a, uncertain, SendSchedule::Now).await;
    server.st().submit_script.push_back(Err(SubmitError {
        code: ErrorCode::NetworkUnavailable,
        phase: SubmitPhase::AfterTransmissionStarted,
    }));
    h.exec(Command::ProcessOutbox { account: a }).await;

    let in_undo = ready(&h, a, "Still in undo").await;
    let undo_item = send(&h, a, in_undo, SendSchedule::UndoWindow { seconds: 5 }).await;

    let submitted_before = server.st().submitted.len();

    // Network returns: sync succeeds and brings both transient items forward, then ProcessOutbox sends them.
    h.sync(a).await;
    h.exec(Command::ProcessOutbox { account: a }).await;

    let remaining = h.store.outbox(a).unwrap();
    assert!(remaining.iter().all(|i| i.id != parked_item.id && i.id != backed_off_item.id), "both transient items sent");
    assert_eq!(server.st().submitted.len(), submitted_before + 2, "exactly the two transient items went out");
    assert!(
        remaining.iter().any(|i| i.id == perm_item.id && matches!(i.state, OutboxState::FailedRetryable { reason: ErrorCode::ServerRejected { .. }, .. })),
        "permanent failure waits for user"
    );
    assert!(
        remaining.iter().any(|i| i.id == unc_item.id && matches!(i.state, OutboxState::UncertainNeedsReview { .. })),
        "uncertain send is never auto-resent"
    );
    assert!(
        remaining.iter().any(|i| i.id == undo_item.id && matches!(i.state, OutboxState::Pending { .. })),
        "active undo window is untouched"
    );

    // Explicitly discarding the uncertain item removes it from outbox without resending.
    let submitted_after = server.st().submitted.len();
    h.exec(Command::ResolveReview { account: a, item: unc_item.id, resolution: ReviewResolution::Discard }).await;
    assert!(h.store.outbox(a).unwrap().iter().all(|i| i.id != unc_item.id));
    assert_eq!(draft(&h, a, uncertain).await.unwrap().outbox, None);
    assert_eq!(server.st().submitted.len(), submitted_after, "discard never sends");
}

async fn wait_for_wait_calls(server: &FakeServer, target: usize) {
    while server.wait_calls.load(std::sync::atomic::Ordering::SeqCst) < target {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn autosave_draft_stores_locally_without_kicking_and_coalesces_uploads() {
    let h = Harness::background();
    h.engine.start().await.unwrap();
    let server = FakeServer::new(Flavor::Imap, "me@company.example");
    let a = h.add("me@company.example", Flavor::Imap.provider(), &server).await;
    tokio::time::timeout(Duration::from_secs(10), wait_for_wait_calls(&server, 1))
        .await
        .expect("initial background sync");

    let d = create(&h, a, DraftKind::New).await;
    for i in 1..=5 {
        let content = DraftContent {
            to: vec![EmailAddress::new("partner@other.example")],
            subject: format!("Bản nháp {i}"),
            text: format!("autosave-revision-{i}"),
            ..DraftContent::default()
        };
        h.exec(Command::AutosaveDraft { account: a, draft: d.id, content }).await;
    }

    // Give the background loop plenty of time to react if anything kicked it (well below the 5 s push timeout).
    tokio::time::sleep(Duration::from_millis(250)).await;
    let stored = draft(&h, a, d.id).await.unwrap();
    assert_eq!(stored.content.subject, "Bản nháp 5");
    assert_eq!(stored.content.text, "autosave-revision-5");
    assert_eq!(h.pending(a), 1, "repeated autosaves coalesce into one pending upload");
    assert_eq!(server.wait_calls.load(std::sync::atomic::Ordering::SeqCst), 1, "no sync pass triggered by create or autosave");
    assert!(server.st().applied.is_empty(), "nothing pushed before the next sync pass");
    assert!(server.msgs_in("Drafts").is_empty());

    // Next sync pushes a single draft containing the latest content.
    h.sync(a).await;
    assert_eq!(h.pending(a), 0);
    assert_eq!(server.st().applied.len(), 1, "exactly one UpsertDraft sent to the server");
    let texts = server.texts_in("Drafts");
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("autosave-revision-5"));
    assert!(!texts[0].contains("autosave-revision-1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn fresh_draft_discarded_before_sync_never_reaches_the_server() {
    let h = Harness::background();
    h.engine.start().await.unwrap();
    let server = FakeServer::new(Flavor::Imap, "me@company.example");
    let a = h.add("me@company.example", Flavor::Imap.provider(), &server).await;
    tokio::time::timeout(Duration::from_secs(10), wait_for_wait_calls(&server, 1))
        .await
        .expect("initial background sync");

    let d = create(&h, a, DraftKind::New).await;
    let content = DraftContent { subject: "Mở rồi đóng".into(), text: "chưa kịp đồng bộ".into(), ..DraftContent::default() };
    h.exec(Command::AutosaveDraft { account: a, draft: d.id, content }).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.pending(a), 1);
    assert!(server.st().applied.is_empty());

    h.exec(Command::DiscardDraft { account: a, draft: d.id }).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(draft(&h, a, d.id).await.is_none());
    assert!(h.messages(a, h.role(a, MailboxRole::Drafts)).is_empty());
    assert_eq!(h.pending(a), 0, "queued upload cancelled locally");
    assert_eq!(server.wait_calls.load(std::sync::atomic::Ordering::SeqCst), 1, "local-only discard needs no sync wake");
    assert!(server.st().applied.is_empty());
    assert!(server.msgs_in("Drafts").is_empty());

    // Even after a full sync, the server never sees the discarded draft.
    h.sync(a).await;
    assert!(server.st().applied.is_empty());
    assert!(server.msgs_in("Drafts").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn update_draft_and_create_agent_draft_still_kick_background_sync() {
    let h = Harness::background();
    h.engine.start().await.unwrap();
    let server = FakeServer::new(Flavor::Imap, "me@company.example");
    let a = h.add("me@company.example", Flavor::Imap.provider(), &server).await;
    tokio::time::timeout(Duration::from_secs(10), wait_for_wait_calls(&server, 1))
        .await
        .expect("initial background sync");

    let d = create(&h, a, DraftKind::New).await;
    let content = DraftContent {
        to: vec![EmailAddress::new("partner@other.example")],
        subject: "Lưu tay".into(),
        text: "explicit-update-draft".into(),
        ..DraftContent::default()
    };
    h.exec(Command::UpdateDraft { account: a, draft: d.id, content }).await;
    tokio::time::timeout(Duration::from_secs(3), wait_for_wait_calls(&server, 2))
        .await
        .expect("UpdateDraft kicks background sync well before the 5 s push timeout");
    assert_eq!(h.pending(a), 0);
    let texts = server.texts_in("Drafts");
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("explicit-update-draft"));

    // MCP / agent draft creation preserves its immediate kick.
    let CommandResult::Draft { draft: agent } =
        h.exec(Command::CreateAgentDraft { account: a, kind: DraftKind::New }).await
    else {
        panic!()
    };
    assert!(agent.created_by_agent);
    tokio::time::timeout(Duration::from_secs(3), wait_for_wait_calls(&server, 3))
        .await
        .expect("CreateAgentDraft kicks background sync");
    assert_eq!(h.pending(a), 0);
    assert_eq!(server.msgs_in("Drafts").len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_sync_preserves_newer_unpushed_autosave_without_gmail_duplicates() {
    for (flavor, drafts_name) in [(Flavor::Imap, "Drafts"), (Flavor::Gmail, "[Gmail]/Drafts")] {
        let (h, server, a) = setup(flavor, "me@company.example").await;
        let d = create(&h, a, DraftKind::New).await;
        let v1 = DraftContent {
            to: vec![EmailAddress::new("partner@other.example")],
            subject: "Kế hoạch".into(),
            text: "version-1".into(),
            ..DraftContent::default()
        };
        h.exec(Command::UpdateDraft { account: a, draft: d.id, content: v1 }).await;
        h.sync(a).await;
        // Second sync ensures Gmail learns both the Drafts APPENDUID and the global id.
        h.sync(a).await;
        assert_eq!(server.msgs_in(drafts_name).len(), 1, "{flavor:?}");

        for text in ["version-2", "version-3"] {
            let content = DraftContent {
                to: vec![EmailAddress::new("partner@other.example")],
                subject: "Kế hoạch".into(),
                text: text.into(),
                ..DraftContent::default()
            };
            h.exec(Command::AutosaveDraft { account: a, draft: d.id, content }).await;
        }
        assert_eq!(h.pending(a), 1, "{flavor:?}");

        // Sync pulls the older server copy first, then pushes the pending autosave:
        // local newer content must survive and replace the single server draft cleanly.
        h.sync(a).await;
        assert_eq!(draft(&h, a, d.id).await.unwrap().content.text, "version-3", "{flavor:?}");
        assert_eq!(h.pending(a), 0, "{flavor:?}");
        let texts = server.texts_in(drafts_name);
        assert_eq!(texts.len(), 1, "{flavor:?}: no duplicate drafts");
        assert!(texts[0].contains("version-3"), "{flavor:?}");

        h.sync(a).await;
        assert_eq!(h.messages(a, h.role(a, MailboxRole::Drafts)).len(), 1, "{flavor:?}");
        assert_eq!(server.msgs_in(drafts_name).len(), 1, "{flavor:?}");

        // Once queued in outbox, AutosaveDraft is refused like UpdateDraft.
        send(&h, a, d.id, SendSchedule::UndoWindow { seconds: 10 }).await;
        let rejected = h
            .try_exec(Command::AutosaveDraft {
                account: a,
                draft: d.id,
                content: DraftContent { text: "late".into(), ..DraftContent::default() },
            })
            .await;
        assert!(matches!(rejected, Err(vietmail_core_types::ErrorCode::InvalidTransition { .. })), "{flavor:?}");
    }
}
