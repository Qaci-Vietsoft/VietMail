//! folders-labels-rules › Sweep and Quick Steps Automation; email-threading › Focused Inbox.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use support::{DAY_MS, FakeServer, Flavor, HOUR_MS, Harness, T0, mail};
use vietmail_core_types::{AccountId, EmailAddress, Keyword, MailboxRole, UtcTimestamp};
use vietmail_engine::{Command, CommandResult, Query, QueryResult, ThreadSort};
use vietmail_model::{Focus, QuickAction, QuickStep, SweepMode};
use vietmail_ports::Page;

const ME: &str = "me@company.example";

async fn setup() -> (Harness, std::sync::Arc<FakeServer>, AccountId) {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, ME);
    let a = h.add(ME, Flavor::Jmap.provider(), &server).await;
    (h, server, a)
}

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

/// Dọn thư theo người gửi bằng Sweep giữ lại thư mới nhất.
#[tokio::test(flavor = "multi_thread")]
async fn sweep_keeps_the_latest_and_moves_the_rest_to_trash_through_pending_ops() {
    let (h, server, a) = setup().await;
    for i in 0..5 {
        server.deliver(mail("promo@shop.example", ME, &format!("Khuyến mãi {i}"), &format!("p{i}@shop"), "Giảm giá"), &["Inbox"], at(T0 - (5 - i) * DAY_MS));
    }
    server.deliver(mail("boss@company.example", ME, "Họp", "b1@c", "9h"), &["Inbox"], at(T0 - DAY_MS));
    h.sync(a).await;
    let (inbox, trash) = (h.role(a, MailboxRole::Inbox), h.role(a, MailboxRole::Trash));
    let mode = SweepMode::KeepLatest;
    let sender = EmailAddress::new("Promo@Shop.example");
    // Counted first (the question "Chuyển 4 thư…?"), nothing moved yet.
    let QueryResult::SweepTargets { messages: planned } =
        h.query(Query::SweepTargets { account: a, mailbox: inbox, sender: sender.clone(), mode }).await
    else {
        panic!()
    };
    assert_eq!(planned.len(), 4);
    assert_eq!(h.messages(a, inbox).len(), 6, "a count moves nothing");
    let CommandResult::Swept { moved: 4, messages, rule: None } =
        h.exec(Command::Sweep { account: a, mailbox: inbox, sender, mode, to: trash }).await
    else {
        panic!()
    };
    let mut sorted = messages.clone();
    sorted.sort();
    let mut expected = planned.clone();
    expected.sort();
    assert_eq!(sorted, expected, "the moved ones are the counted ones, for Hoàn tác");

    let left: Vec<String> = h.messages(a, inbox).into_iter().map(|m| m.subject).collect();
    assert!(left.contains(&"Khuyến mãi 4".to_owned()) && left.contains(&"Họp".to_owned()) && left.len() == 2, "{left:?}");
    assert_eq!(h.messages(a, trash).len(), 4);
    assert_eq!(h.pending(a), 4, "queued, one op per message");
    h.sync(a).await;
    assert_eq!(server.msgs_in("Trash").len(), 4);
    assert_eq!(h.pending(a), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn sweep_now_and_in_the_future_saves_a_rule() {
    let (h, server, a) = setup().await;
    server.deliver(mail("news@shop.example", ME, "Bản tin", "n1@shop", "x"), &["Inbox"], at(T0 - DAY_MS));
    h.sync(a).await;
    let (inbox, trash) = (h.role(a, MailboxRole::Inbox), h.role(a, MailboxRole::Trash));
    let sender = EmailAddress::new("news@shop.example");
    let CommandResult::Swept { rule: Some(rule), .. } =
        h.exec(Command::Sweep { account: a, mailbox: inbox, sender, mode: SweepMode::MoveAllAndFuture, to: trash }).await
    else {
        panic!()
    };
    let QueryResult::Rules { rules } = h.query(Query::Rules { account: a }).await else { panic!() };
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, rule, "the rule Hoàn tác removes");
    assert_eq!(rules[0].actions, [vietmail_model::Action::MoveTo { mailbox: trash }]);
    // Sweeping into the same folder, or with no address, is refused.
    let same = Command::Sweep { account: a, mailbox: inbox, sender: EmailAddress::new("x@y.example"), mode: SweepMode::MoveAll, to: inbox };
    assert!(h.try_exec(same).await.is_err());
}

/// Hoàn tác of "Dọn thư": each swept message goes back from Thùng rác to the folder it left,
/// on the server too.
#[tokio::test(flavor = "multi_thread")]
async fn swept_messages_go_back_with_plain_moves() {
    let (h, server, a) = setup().await;
    for i in 0..3 {
        server.deliver(
            mail("promo@shop.example", ME, &format!("Ưu đãi {i}"), &format!("u{i}@shop"), "x"),
            &["Inbox"],
            at(T0 - (3 - i) * DAY_MS),
        );
    }
    h.sync(a).await;
    let (inbox, trash) = (h.role(a, MailboxRole::Inbox), h.role(a, MailboxRole::Trash));
    let sender = EmailAddress::new("promo@shop.example");
    let CommandResult::Swept { messages, .. } =
        h.exec(Command::Sweep { account: a, mailbox: inbox, sender, mode: SweepMode::MoveAll, to: trash }).await
    else {
        panic!()
    };
    assert_eq!(messages.len(), 3);
    h.sync(a).await;
    assert_eq!(server.msgs_in("Trash").len(), 3);
    for message in messages {
        h.exec(Command::MoveMessage { account: a, message, from: trash, to: inbox }).await;
    }
    assert_eq!(h.messages(a, inbox).len(), 3);
    h.sync(a).await;
    assert_eq!(server.msgs_in("Trash").len(), 0);
    assert_eq!(h.pending(a), 0);
}

/// Chạy chuỗi thao tác một nút bằng Quick Steps.
#[tokio::test(flavor = "multi_thread")]
async fn a_quick_step_labels_marks_read_and_archives_in_one_go() {
    let (h, server, a) = setup().await;
    server.deliver(mail("team@company.example", ME, "Báo cáo tuần", "r1@c", "Đính kèm"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let report = h.by_subject(a, inbox, "Báo cáo tuần").id;
    let step = QuickStep {
        name: "Hoàn tất báo cáo".into(),
        actions: vec![QuickAction::AddLabel { label: "Đã xử lý".into() }, QuickAction::MarkRead, QuickAction::Archive],
    };
    h.exec(Command::SaveQuickSteps { account: a, steps: vec![step.clone()] }).await;
    assert_eq!(h.query(Query::QuickSteps { account: a }).await, QueryResult::QuickSteps { steps: vec![step] });
    // A move before the last step is refused when saved.
    let bad = QuickStep { name: "Sai".into(), actions: vec![QuickAction::Delete, QuickAction::MarkRead] };
    assert!(h.try_exec(Command::SaveQuickSteps { account: a, steps: vec![bad] }).await.is_err());

    h.exec(Command::RunQuickStep { account: a, name: "hoàn tất báo cáo".into(), message: report, mailbox: inbox }).await;
    let m = h.message(a, report).unwrap();
    assert!(!m.mailboxes.contains(&inbox), "archived");
    assert!(m.keywords.iter().any(|k| k.as_str() == Keyword::SEEN));
    let labelled = m.mailboxes.iter().any(|id| h.mailboxes(a).iter().any(|b| b.id == *id && b.name == "Đã xử lý"));
    assert!(labelled, "{:?}", m.mailboxes);
    assert!(h.pending(a) >= 3, "all three changes queued for the server");
    h.sync(a).await;
    assert_eq!(h.pending(a), 0);
    assert!(server.msgs_in("Inbox").is_empty());
}

async fn tab(h: &Harness, a: AccountId, focus: Focus) -> Vec<String> {
    let inbox = h.role(a, MailboxRole::Inbox);
    let q = Query::Threads {
        account: a,
        mailbox: inbox,
        sort: ThreadSort::DateDesc,
        pinned_first: false,
        page: Page { offset: 0, limit: 50 },
        focus: Some(focus),
    };
    let QueryResult::Threads { threads, .. } = h.query(q).await else { panic!() };
    threads.into_iter().map(|t| t.subject).collect()
}

/// Phân loại hộp thư Ưu tiên và Khác kèm ghi đè người gửi.
#[tokio::test(flavor = "multi_thread")]
async fn colleagues_are_focused_newsletters_are_other_and_the_user_can_move_a_sender() {
    let (h, server, a) = setup().await;
    // The user wrote to the colleague before.
    server.deliver(mail(ME, "dong.nghiep@company.example", "Re: Kế hoạch", "s1@c", "OK"), &["Sent"], at(T0 - 2 * DAY_MS));
    server.deliver(mail("dong.nghiep@company.example", ME, "Kế hoạch", "c1@c", "Anh xem"), &["Inbox"], at(T0 - HOUR_MS));
    let promo = String::from_utf8(mail("deals@shop.example", ME, "Siêu sale", "d1@shop", "Giảm 50%")).unwrap().replacen(
        "Subject:",
        "List-Unsubscribe: <https://shop.example/u>\r\nPrecedence: bulk\r\nSubject:",
        1,
    );
    server.deliver(promo.clone().into_bytes(), &["Inbox"], at(T0 - 2 * HOUR_MS));
    h.sync(a).await;
    assert_eq!(tab(&h, a, Focus::Focused).await, ["Kế hoạch"]);
    assert_eq!(tab(&h, a, Focus::Other).await, ["Siêu sale"]);

    let sender = EmailAddress::new("deals@shop.example");
    h.exec(Command::SetFocusOverride { account: a, sender, focus: Some(Focus::Focused) }).await;
    // Current and future mail of that sender.
    let next = promo.replace("Siêu sale", "Sale cuối tuần").replace("d1@shop", "d2@shop");
    server.deliver(next.into_bytes(), &["Inbox"], at(T0 - 30 * 60_000));
    h.sync(a).await;
    let focused = tab(&h, a, Focus::Focused).await;
    assert!(focused.contains(&"Siêu sale".to_owned()) && focused.contains(&"Sale cuối tuần".to_owned()), "{focused:?}");
    assert!(tab(&h, a, Focus::Other).await.is_empty());
}

/// Gợi ý người nhận khi soạn thư: người từng được gửi thư hoặc được trả lời, hay liên lạc nhất trước.
#[tokio::test(flavor = "multi_thread")]
async fn correspondents_are_the_people_written_to_ranked_by_count_then_recency() {
    let (h, server, a) = setup().await;
    let sent = |to: &str, id: &str, ms: i64| {
        server.deliver(mail(ME, to, "Gửi đi", id, "x"), &["Sent"], at(ms));
    };
    sent("Trần Bình <binh@company.example>", "s1@c", T0 - 5 * DAY_MS);
    sent("Bình Trần <BINH@company.example>", "s2@c", T0 - DAY_MS);
    sent("le.minh@company.example", "s3@c", T0 - 2 * HOUR_MS);
    sent("an@partner.example", "s4@c", T0 - 3 * DAY_MS);
    sent("an@partner.example", "s5@c", T0 - 4 * DAY_MS);
    sent(ME, "s6@c", T0 - HOUR_MS);
    // Answered mail counts its sender; unanswered mail does not.
    server.deliver(mail("Khách <khach@shop.example>", ME, "Hỏi giá", "k1@shop", "?"), &["Inbox"], at(T0 - HOUR_MS));
    server.deliver(mail("spam@shop.example", ME, "Quảng cáo", "q1@shop", "!"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let inbox = h.role(a, MailboxRole::Inbox);
    let asked = h.by_subject(a, inbox, "Hỏi giá").id;
    h.exec(Command::SetKeyword { account: a, message: asked, keyword: Keyword::new(Keyword::ANSWERED).unwrap(), set: true }).await;

    let QueryResult::Correspondents { people } = h.query(Query::Correspondents { account: a }).await else { panic!() };
    let addrs: Vec<String> = people.iter().map(EmailAddress::key).collect();
    assert_eq!(
        addrs,
        ["binh@company.example", "an@partner.example", "khach@shop.example", "le.minh@company.example"],
        "two messages first (the more recent of them first), then one each by recency; own address left out"
    );
    assert_eq!(people[0].name.as_deref(), Some("Bình Trần"), "the latest name seen");
    assert_eq!(people[2].name.as_deref(), Some("Khách"));
}
