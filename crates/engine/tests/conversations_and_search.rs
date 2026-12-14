//! email-threading › Conversation Querying, Sorting (MVP part) and email-search › Offline
//! Vietnamese Accent-Insensitive Word Index over HTML-only messages.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use support::{DAY_MS, FakeServer, Flavor, HOUR_MS, Harness, T0};
use vietmail_core_types::{AccountId, MailboxRole, ProviderKind, UtcTimestamp};
use vietmail_engine::{Query, QueryResult, ThreadSort, ThreadView};
use vietmail_ports::Page;

const ALL: Page = Page { offset: 0, limit: 100 };

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

/// A message with optional reply headers and a given body type.
fn message(from: &str, subject: &str, id: &str, in_reply_to: Option<&str>, content_type: &str, body: &str) -> Vec<u8> {
    let reply = in_reply_to.map(|p| format!("In-Reply-To: <{p}>\r\nReferences: <{p}>\r\n")).unwrap_or_default();
    format!(
        "From: {from}\r\nTo: me@company.example\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\n{reply}\
         Date: Tue, 8 Dec 2026 08:00:00 +0700\r\nMIME-Version: 1.0\r\nContent-Type: {content_type}; charset=utf-8\r\n\
         Content-Transfer-Encoding: 8bit\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

fn text(from: &str, subject: &str, id: &str, in_reply_to: Option<&str>, body: &str) -> Vec<u8> {
    message(from, subject, id, in_reply_to, "text/plain", body)
}

async fn threads(h: &Harness, account: AccountId, sort: ThreadSort, pinned_first: bool, page: Page) -> (Vec<ThreadView>, u64) {
    let mailbox = h.role(account, MailboxRole::Inbox);
    match h.query(Query::Threads { account, mailbox, sort, pinned_first, page, focus: None }).await {
        QueryResult::Threads { threads, total } => (threads, total),
        other => panic!("{other:?}"),
    }
}

/// Inbox: a 3-message conversation today (one unread), a single message yesterday, and a
/// pinned message from last week.
async fn inbox() -> (Harness, AccountId) {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "me@company.example");
    let today = [
        server.deliver(text("An <an@school.example>", "Lịch thi", "a1@x", None, "Lịch thi cuối kỳ"), &["Inbox"], at(T0 - 3 * HOUR_MS)),
        server.deliver(text("Bình <binh@school.example>", "Re: Lịch thi", "a2@x", Some("a1@x"), "Đã nhận"), &["Inbox"], at(T0 - 2 * HOUR_MS)),
        server.deliver(
            text("An <an@school.example>", "RE: Lịch thi", "a3@x", Some("a2@x"), "Phòng   thi\r\nđổi sang   B2"),
            &["Inbox"],
            at(T0 - HOUR_MS),
        ),
    ];
    server.touch_keywords(today[0], &["$seen", "$important"], &[]);
    server.touch_keywords(today[1], &["$seen", "$flagged"], &[]);
    let yesterday = server.deliver(text("Cường <cuong@x.example>", "Bảng điểm", "b1@x", None, "Xem điểm"), &["Inbox"], at(T0 - DAY_MS));
    server.touch_keywords(yesterday, &["$seen"], &[]);
    let old = server.deliver(text("Dũng <dung@x.example>", "Học bổng", "c1@x", None, "Hồ sơ học bổng"), &["Inbox"], at(T0 - 7 * DAY_MS));
    server.touch_keywords(old, &["$seen", "vm-pinned"], &[]);
    let a = h.add("me@company.example", ProviderKind::Stalwart, &server).await;
    h.sync(a).await;
    (h, a)
}

fn subjects(rows: &[ThreadView]) -> Vec<&str> {
    rows.iter().map(|t| t.subject.as_str()).collect()
}

/// email-threading › Truy vấn hộp thư đến ở chế độ hội thoại với thư đã ghim.
#[tokio::test(flavor = "multi_thread")]
async fn pinned_conversation_comes_first_then_newest_with_exact_counts() {
    let (h, a) = inbox().await;
    let (rows, total) = threads(&h, a, ThreadSort::DateDesc, true, ALL).await;
    assert_eq!(total, 3);
    assert_eq!(subjects(&rows), ["Học bổng", "RE: Lịch thi", "Bảng điểm"]);
    assert!(rows[0].pinned && !rows[1].pinned);

    let conversation = &rows[1];
    assert_eq!((conversation.total, conversation.unread), (3, 1));
    assert_eq!(conversation.messages.len(), 3);
    assert!(conversation.flagged);
    assert!(conversation.important);
    assert!(!conversation.junk && !rows[0].important && !rows[2].important);
    let senders: Vec<&str> = conversation.participants.iter().map(|p| p.addr.as_str()).collect();
    assert_eq!(senders, ["an@school.example", "binh@school.example"]);
    assert_eq!(conversation.snippet, "Phòng thi đổi sang B2");
    assert_eq!((rows[2].total, rows[2].unread), (1, 0));

    let (plain, _) = threads(&h, a, ThreadSort::DateDesc, false, ALL).await;
    assert_eq!(subjects(&plain), ["RE: Lịch thi", "Bảng điểm", "Học bổng"], "without pinned_first: by date only");
}

#[tokio::test(flavor = "multi_thread")]
async fn conversations_sort_by_date_sender_and_subject_and_page() {
    let (h, a) = inbox().await;
    let order = |rows: Vec<ThreadView>| rows.into_iter().map(|t| t.subject).collect::<Vec<_>>();
    assert_eq!(order(threads(&h, a, ThreadSort::DateAsc, false, ALL).await.0), ["Học bổng", "Bảng điểm", "RE: Lịch thi"]);
    // Latest senders: An, Cường, Dũng.
    assert_eq!(order(threads(&h, a, ThreadSort::Sender, false, ALL).await.0), ["RE: Lịch thi", "Bảng điểm", "Học bổng"]);
    // "RE: Lịch thi" sorts as "lịch thi".
    assert_eq!(order(threads(&h, a, ThreadSort::Subject, false, ALL).await.0), ["Bảng điểm", "Học bổng", "RE: Lịch thi"]);
    // Pinned first applies inside any sort.
    assert_eq!(order(threads(&h, a, ThreadSort::Subject, true, ALL).await.0), ["Học bổng", "Bảng điểm", "RE: Lịch thi"]);

    let (page, total) = threads(&h, a, ThreadSort::DateDesc, false, Page { offset: 1, limit: 1 }).await;
    assert_eq!((order(page), total), (vec!["Bảng điểm".to_owned()], 3));
}

#[tokio::test(flavor = "multi_thread")]
async fn label_query_groups_across_mailboxes_and_pages_after_filtering() {
    for (flavor, inbox, trash, junk) in [
        (Flavor::Jmap, "Inbox", "Trash", "Junk"),
        (Flavor::Gmail, "INBOX", "[Gmail]/Trash", "[Gmail]/Spam"),
        (Flavor::Imap, "INBOX", "Trash", "Junk"),
    ] {
        let h = Harness::new();
        let server = FakeServer::new(flavor, "me@company.example");
        let label = "Dự án";
        server.add_mailbox("Archive");
        if flavor != Flavor::Imap {
            server.add_mailbox(label);
        }
        let from = "An <an@school.example>";
        let deliver_labelled = |subject, id, folder, date, pinned| {
            let boxes = if flavor == Flavor::Imap { vec![folder] } else { vec![folder, label] };
            let key = server.deliver(text(from, subject, id, None, subject), &boxes, at(T0 - date));
            if flavor == Flavor::Imap {
                server.touch_keywords(key, &["vm-label-du-an"], &[]);
            }
            if pinned {
                server.touch_keywords(key, &["vm-pinned"], &[]);
            }
        };
        deliver_labelled("Dự toán", "budget@x", inbox, 3 * HOUR_MS, false);
        server.deliver(text(from, "Re: Dự toán", "reply@x", Some("budget@x"), "Bản sửa"), &["Archive"], at(T0 - HOUR_MS));
        deliver_labelled("Kế hoạch", "plan@x", "Archive", DAY_MS, true);
        deliver_labelled("Đã xóa", "deleted@x", trash, 0, true);
        deliver_labelled("Thư rác", "spam@x", junk, 0, true);
        server.deliver(text(from, "Không nhãn", "none@x", None, "Khác"), &[inbox], at(T0));
        let a = h.add("me@company.example", flavor.provider(), &server).await;
        h.sync(a).await;

        let query = |label: &str, sort, pinned_first, page| h.query(Query::ThreadsByLabel {
            account: a, label: label.into(), sort, pinned_first, page,
        });
        let read = |result| match result {
            QueryResult::Threads { threads, total } => (threads, total),
            other => panic!("{other:?}"),
        };
        let decomposed = "  DU\u{031b}\u{0323} A\u{0301}N  ";
        let (rows, total) = read(query(decomposed, ThreadSort::DateDesc, false, ALL).await);
        assert_eq!(total, 2, "{flavor:?}");
        assert_eq!(subjects(&rows), ["Re: Dự toán", "Kế hoạch"]);
        assert_eq!((rows[0].total, rows[0].snippet.as_str()), (2, "Bản sửa"));
        assert!(rows[1].pinned);

        let (rows, total) = read(query(label, ThreadSort::DateDesc, true, Page { offset: 1, limit: 1 }).await);
        assert_eq!((subjects(&rows), total), (vec!["Re: Dự toán"], 2));
        let (rows, _) = read(query(label, ThreadSort::DateAsc, false, ALL).await);
        assert_eq!(subjects(&rows), ["Kế hoạch", "Re: Dự toán"]);
        assert_eq!(read(query("Nhãn lạ", ThreadSort::Subject, true, ALL).await), (vec![], 0));
    }
}

/// email-search › Tìm kiếm không dấu khớp từ có chứa chữ đ/Đ trên cả thư chỉ có HTML.
/// (The AND clause, decrypted text never indexed, is covered by
/// `secure_mail::decrypted_plaintext_never_reaches_blobs_store_or_search_index`.)
#[tokio::test(flavor = "multi_thread")]
async fn html_only_message_is_found_offline_by_accentless_words() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Jmap, "me@company.example");
    let html = "<html><body><p>Địa điểm giao tại <b>Đà Nẵng</b></p><script>var mat_khau = 1</script></body></html>";
    server.deliver(
        message("shop@x.example", "Đơn hàng tháng 12 đã duyệt", "o1@x", None, "text/html", html),
        &["Inbox"],
        at(T0 - HOUR_MS),
    );
    server.deliver(text("shop@x.example", "Khác", "o2@x", None, "không liên quan"), &["Inbox"], at(T0 - HOUR_MS));
    let a = h.add("me@company.example", ProviderKind::Stalwart, &server).await;
    h.sync(a).await;
    server.st().offline = true;

    let search = |q: &str| Query::Search { account: a, query: q.into(), mailbox: None };
    let QueryResult::Messages { messages } = h.query(search("don hang da nang")).await else { panic!() };
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].subject, "Đơn hàng tháng 12 đã duyệt");
    let QueryResult::Messages { messages } = h.query(search("dia diem")).await else { panic!() };
    assert_eq!(messages.len(), 1, "words found only in the HTML body");
    let QueryResult::Messages { messages } = h.query(search("mat_khau")).await else { panic!() };
    assert!(messages.is_empty(), "script text is never indexed");
}
