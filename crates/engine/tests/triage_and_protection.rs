//! email-messaging › Pin and Archive; spam-phishing-defense › one-button report, external
//! sender warning and safe one-click unsubscribe, through the engine facade.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::Arc;

use support::{FakeServer, Flavor, HOUR_MS, Harness, RecordingUnsubscribe, T0, kw};
use vietmail_core_types::{
    AccountId, AuthWarning, DisplayBlock, ErrorCode, ImageState, Keyword, MailboxId, MailboxRole, MessageId,
    PhishingWarning, UnsubscribeBlock, UtcTimestamp,
};
use vietmail_engine::{
    Command, CommandResult, DomainEvent, MessageView, Query, QueryResult, ReportKind, SecurityPolicy, ThreadSort,
    UnsubscribeOption,
};
use vietmail_ports::Page;

const ME: &str = "an@company.edu.vn";

fn raw(from: &str, subject: &str, extra_headers: &str, html: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{}@x>\r\n{extra_headers}\
         Date: Tue, 8 Dec 2026 08:00:00 +0700\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n",
        subject.replace(' ', "-")
    )
    .into_bytes()
}

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

async fn account(h: &Harness, flavor: Flavor) -> (Arc<FakeServer>, AccountId) {
    let server = FakeServer::new(flavor, ME);
    let a = h.add(ME, flavor.provider(), &server).await;
    (server, a)
}

async fn read(h: &Harness, account: AccountId, message: MessageId) -> MessageView {
    match h.exec(Command::ReadMessage { account, message }).await {
        CommandResult::Reading { view } => *view,
        other => panic!("{other:?}"),
    }
}

fn image_states(blocks: &[DisplayBlock]) -> Vec<ImageState> {
    vietmail_html_blocks::images(blocks).into_iter().map(|(_, s)| s).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn cid_resolves_only_from_the_message_and_junk_blocks_it() {
    let h = Harness::new();
    let (server, a) = account(&h, Flavor::Jmap).await;
    let body = concat!(
        "From: sender@example.org\r\nSubject: Photo\r\nMessage-ID: <photo@x>\r\n",
        "MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=parts\r\n\r\n",
        "--parts\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:logo%40x\"><img src=\"cid:missing\">\r\n",
        "--parts\r\nContent-Type: image/gif\r\nContent-ID: <logo@x>\r\nContent-Disposition: inline\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nR0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==\r\n--parts--\r\n"
    );
    server.deliver(body.as_bytes().to_vec(), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let id = inbox_message(&h, a, "Photo");
    let view = read(&h, a, id).await;
    assert_eq!(image_states(&view.blocks), [ImageState::Decoded, ImageState::Rejected]);
    assert!(view.inline_images["logo@x"].starts_with(b"GIF89a"));
    assert!(!serde_json::to_string(&view).unwrap().contains("inline_images"));
    h.exec(Command::ReportMessage { account: a, message: id, kind: ReportKind::Phishing }).await;
    let junk = read(&h, a, id).await;
    assert!(junk.inline_images.is_empty());
    assert_eq!(image_states(&junk.blocks), [ImageState::Blocked; 2]);
}

fn inbox_message(h: &Harness, a: AccountId, subject: &str) -> MessageId {
    h.by_subject(a, h.role(a, MailboxRole::Inbox), subject).id
}

/// email-messaging › Lưu trữ và ghim một email trong Hộp thư đến.
#[tokio::test(flavor = "multi_thread")]
async fn pin_goes_first_and_archive_leaves_the_inbox_without_reaching_trash() {
    for flavor in [Flavor::Jmap, Flavor::Imap, Flavor::Gmail] {
        let h = Harness::new();
        let (server, a) = account(&h, flavor).await;
        server.deliver(raw("Thầy Bình <binh@company.edu.vn>", "Lich thi", "", "<p>x</p>"), &[inbox_name(flavor)], at(T0 - 3 * HOUR_MS));
        server.deliver(raw("Lan <lan@company.edu.vn>", "Thong bao", "", "<p>y</p>"), &[inbox_name(flavor)], at(T0 - HOUR_MS));
        let archived_key =
            server.deliver(raw("CLB <clb@company.edu.vn>", "Ban tin", "", "<p>z</p>"), &[inbox_name(flavor)], at(T0 - 2 * HOUR_MS));
        h.sync(a).await;
        let pinned = inbox_message(&h, a, "Lich thi");
        let archived = inbox_message(&h, a, "Ban tin");

        h.exec(Command::SetPinned { account: a, message: pinned, pinned: true }).await;
        h.exec(Command::ArchiveMessage { account: a, message: archived }).await;

        // Locally at once: pinned first, the archived message out of the Inbox.
        let inbox = h.role(a, MailboxRole::Inbox);
        let QueryResult::Threads { threads, .. } = h
            .query(Query::Threads { account: a, mailbox: inbox, sort: ThreadSort::DateDesc, pinned_first: true, page: Page { offset: 0, limit: 10 }, focus: None })
            .await
        else {
            panic!()
        };
        let subjects: Vec<&str> = threads.iter().map(|t| t.subject.as_str()).collect();
        assert_eq!(subjects, ["Lich thi", "Thong bao"], "{flavor:?}");
        assert!(threads[0].pinned);
        assert!(h.message(a, pinned).unwrap().keywords.contains(&kw(Keyword::PINNED)));

        h.sync(a).await;
        assert_eq!(h.pending(a), 0, "{flavor:?}");
        // On the server: the keyword, and the archived message kept outside Inbox and Trash.
        let pinned_now = server.msgs_in(inbox_name(flavor)).into_iter().find(|m| String::from_utf8_lossy(&m.raw).contains("Lich thi")).unwrap();
        assert!(pinned_now.keywords.contains(&kw(Keyword::PINNED)), "{flavor:?}");
        assert!(!server.texts_in(inbox_name(flavor)).iter().any(|t| t.contains("Ban tin")), "{flavor:?}");
        assert!(!server.texts_in(trash_name(flavor)).iter().any(|t| t.contains("Ban tin")), "{flavor:?}");
        match flavor {
            // Gmail: only the Inbox label went; the message still exists (All Mail).
            Flavor::Gmail => {
                let m = server.msg(archived_key).expect("still on the server");
                assert!(m.boxes.is_empty(), "{:?}", m.boxes);
            }
            _ => {
                assert!(server.texts_in("Archive").iter().any(|t| t.contains("Ban tin")), "{flavor:?}");
                let archive = h.mailbox_named(a, "Archive");
                assert_eq!(h.messages(a, archive).len(), 1, "{flavor:?}");
            }
        }
    }
}

fn inbox_name(flavor: Flavor) -> &'static str {
    match flavor {
        Flavor::Jmap => "Inbox",
        _ => "INBOX",
    }
}

fn trash_name(flavor: Flavor) -> &'static str {
    match flavor {
        Flavor::Gmail => "[Gmail]/Trash",
        _ => "Trash",
    }
}

/// Archiving reuses the server's Archive folder and refuses a message that is not in the Inbox.
#[tokio::test(flavor = "multi_thread")]
async fn archive_reuses_an_existing_archive_folder_and_needs_an_inbox_message() {
    let h = Harness::new();
    let (server, a) = account(&h, Flavor::Jmap).await;
    server.add_mailbox("archive");
    server.deliver(raw("Lan <lan@company.edu.vn>", "Mot", "", "<p>1</p>"), &["Inbox"], at(T0 - HOUR_MS));
    server.deliver(raw("Lan <lan@company.edu.vn>", "Hai", "", "<p>2</p>"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let folders_before = h.mailboxes(a).len();
    let one = inbox_message(&h, a, "Mot");
    h.exec(Command::ArchiveMessage { account: a, message: one }).await;
    assert_eq!(h.mailboxes(a).len(), folders_before, "no second Archive folder");
    assert_eq!(
        h.try_exec(Command::ArchiveMessage { account: a, message: one }).await,
        Err(ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Mailbox })
    );
    h.sync(a).await;
    assert!(server.texts_in("archive").iter().any(|t| t.contains("Mot")));
}

/// spam-phishing-defense › Người dùng bấm báo cáo lừa đảo một nút từ Hộp thư đến.
#[tokio::test(flavor = "multi_thread")]
async fn report_phishing_marks_junk_moves_through_pending_ops_and_blocks_images_at_once() {
    let mut h = Harness::new();
    let (server, a) = account(&h, Flavor::Jmap).await;
    let key = server.deliver(
        raw("IT Support <it@company-edu.example>", "Xac minh tai khoan", "", r#"<p>Bấm vào <img src="https://tracker.example/p.gif"></p>"#),
        &["Inbox"],
        at(T0 - HOUR_MS),
    );
    server.touch_keywords(key, &["$notjunk"], &[]);
    h.sync(a).await;
    let id = inbox_message(&h, a, "Xac minh tai khoan");
    // "Luôn hiện" (the default asks first), so that the report is what blocks the images.
    let QueryResult::SecurityPolicy { policy } = h.query(Query::SecurityPolicy { account: a }).await else {
        panic!("security policy")
    };
    let policy = SecurityPolicy { remote_images: vietmail_engine::RemoteImagesMode::Always, ..policy };
    h.exec(Command::SetSecurityPolicy { account: a, policy }).await;
    assert_eq!(image_states(&read(&h, a, id).await.blocks), vec![ImageState::RemoteAllowed]);
    // Even explicitly allowing the sender cannot override Junk.
    h.exec(Command::AllowRemoteImages { account: a, sender: "it@company-edu.example".into(), allow: true }).await;
    assert_eq!(image_states(&read(&h, a, id).await.blocks), vec![ImageState::RemoteAllowed]);
    h.drain();

    // Offline: the report is local first, queued for the server.
    server.st().offline = true;
    assert_eq!(h.exec(Command::ReportMessage { account: a, message: id, kind: ReportKind::Phishing }).await, CommandResult::Done);
    let local = h.message(a, id).unwrap();
    let junk = h.role(a, MailboxRole::Junk);
    assert!(local.keywords.contains(&kw(Keyword::JUNK)) && !local.keywords.contains(&kw(Keyword::NOTJUNK)));
    assert_eq!(local.mailboxes.iter().copied().collect::<Vec<_>>(), vec![junk]);
    assert!(h.pending(a) >= 2, "keyword and move queued as pending-ops");
    assert_eq!(image_states(&read(&h, a, id).await.blocks), vec![ImageState::Blocked], "images blocked at once");
    assert!(
        h.drain().contains(&DomainEvent::MessageReported { account: a, message: id, kind: ReportKind::Phishing }),
        "security event"
    );

    // Back online: the server gets the signal.
    server.st().offline = false;
    h.sync(a).await;
    assert_eq!(h.pending(a), 0);
    let on_server = server.msg(key).unwrap();
    assert!(on_server.keywords.contains(&kw(Keyword::JUNK)) && !on_server.keywords.contains(&kw(Keyword::NOTJUNK)));
    assert_eq!(on_server.boxes, vec![server.mailbox("Junk")]);
    assert_eq!(image_states(&read(&h, a, id).await.blocks), vec![ImageState::Blocked]);
}

/// ReportSpam on Gmail: the Inbox label goes and the Spam label comes, like the Gmail web app.
#[tokio::test(flavor = "multi_thread")]
async fn report_spam_on_gmail_relabels_to_spam() {
    let h = Harness::new();
    let (server, a) = account(&h, Flavor::Gmail).await;
    let key = server.deliver(raw("Shop <deal@shop.example>", "Khuyen mai", "", "<p>sale</p>"), &["INBOX"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let id = inbox_message(&h, a, "Khuyen mai");
    h.exec(Command::ReportMessage { account: a, message: id, kind: ReportKind::Spam }).await;
    h.sync(a).await;
    let m = server.msg(key).unwrap();
    assert_eq!(m.boxes, vec![server.mailbox("[Gmail]/Spam")]);
    assert!(m.keywords.contains(&kw(Keyword::JUNK)));
}

/// Hoàn tác of a report: the message is back where it was (Inbox; on Gmail the Inbox label),
/// out of Junk, `$junk` off and `$notjunk` back, on the server too.
#[tokio::test(flavor = "multi_thread")]
async fn unreport_puts_a_reported_message_back_where_it_was() {
    for flavor in [Flavor::Jmap, Flavor::Gmail] {
        let h = Harness::new();
        let (server, a) = account(&h, flavor).await;
        let key = server.deliver(
            raw("Shop <deal@shop.example>", "Khuyen mai", "", "<p>sale</p>"),
            &[inbox_name(flavor)],
            at(T0 - HOUR_MS),
        );
        server.touch_keywords(key, &["$notjunk"], &[]);
        h.sync(a).await;
        let id = inbox_message(&h, a, "Khuyen mai");
        let before: Vec<MailboxId> = h.message(a, id).unwrap().mailboxes.iter().copied().collect();
        h.exec(Command::ReportMessage { account: a, message: id, kind: ReportKind::Spam }).await;
        h.sync(a).await;
        let junk = h.role(a, MailboxRole::Junk);
        assert_eq!(h.message(a, id).unwrap().mailboxes.iter().copied().collect::<Vec<_>>(), vec![junk], "{flavor:?}");

        let undo = Command::UnreportMessage { account: a, message: id, mailboxes: before.clone(), notjunk: true };
        assert_eq!(h.exec(undo.clone()).await, CommandResult::Done);
        let local = h.message(a, id).unwrap();
        assert_eq!(local.mailboxes.iter().copied().collect::<Vec<_>>(), before, "{flavor:?}");
        assert!(!local.keywords.contains(&kw(Keyword::JUNK)) && local.keywords.contains(&kw(Keyword::NOTJUNK)));
        h.sync(a).await;
        assert_eq!(h.pending(a), 0, "{flavor:?}");
        let on_server = server.msg(key).unwrap();
        assert!(!on_server.keywords.contains(&kw(Keyword::JUNK)), "{flavor:?}");
        assert!(server.texts_in(inbox_name(flavor)).iter().any(|t| t.contains("sale")), "{flavor:?}");
        // Again: nothing left to do.
        assert_eq!(h.exec(undo).await, CommandResult::Done);
        assert_eq!(h.pending(a), 0);
    }
}

/// Hoàn tác of Lưu trữ: the message is back in Inbox, out of Archive (Gmail: Inbox label back).
#[tokio::test(flavor = "multi_thread")]
async fn unarchive_puts_an_archived_message_back_in_the_inbox() {
    for flavor in [Flavor::Jmap, Flavor::Imap, Flavor::Gmail] {
        let h = Harness::new();
        let (server, a) = account(&h, flavor).await;
        server.deliver(raw("An <an@x.vn>", "Ke hoach", "", "<p>ke hoach</p>"), &[inbox_name(flavor)], at(T0 - HOUR_MS));
        h.sync(a).await;
        let id = inbox_message(&h, a, "Ke hoach");
        let inbox = h.role(a, MailboxRole::Inbox);
        assert_eq!(h.exec(Command::ArchiveMessage { account: a, message: id }).await, CommandResult::Done);
        h.sync(a).await;
        assert!(!h.message(a, id).unwrap().mailboxes.contains(&inbox));

        assert_eq!(h.exec(Command::UnarchiveMessage { account: a, message: id }).await, CommandResult::Done);
        let local = h.message(a, id).unwrap();
        assert!(local.mailboxes.contains(&inbox), "{flavor:?}");
        h.sync(a).await;
        assert_eq!(h.pending(a), 0);
        assert!(server.texts_in(inbox_name(flavor)).iter().any(|t| t.contains("Ke hoach")), "{flavor:?}");
        if flavor != Flavor::Gmail {
            assert!(!server.texts_in("Archive").iter().any(|t| t.contains("Ke hoach")), "{flavor:?}");
            assert_eq!(h.message(a, id).unwrap().mailboxes.len(), 1, "out of Archive: {flavor:?}");
        }
        // Again: nothing to do.
        assert_eq!(h.exec(Command::UnarchiveMessage { account: a, message: id }).await, CommandResult::Done);
    }
}

/// "Không phải thư rác": `$notjunk` replaces `$junk` and the message goes from Junk back to
/// Inbox, queued while offline; on Gmail the Spam label gives way to Inbox.
#[tokio::test(flavor = "multi_thread")]
async fn not_junk_brings_a_message_back_to_the_inbox_offline_first() {
    for flavor in [Flavor::Jmap, Flavor::Gmail] {
        let h = Harness::new();
        let (server, a) = account(&h, flavor).await;
        let spam = if flavor == Flavor::Gmail { "[Gmail]/Spam" } else { "Junk" };
        let key = server.deliver(raw("Shop <deal@shop.example>", "Bao gia", "", "<p>bao gia</p>"), &[spam], at(T0 - HOUR_MS));
        server.touch_keywords(key, &["$junk"], &[]);
        h.sync(a).await;
        let junk = h.role(a, MailboxRole::Junk);
        let inbox = h.role(a, MailboxRole::Inbox);
        let id = h.messages(a, junk).first().map(|m| m.id).expect("the message in Junk");

        server.st().offline = true;
        assert_eq!(h.exec(Command::MarkNotJunk { account: a, message: id }).await, CommandResult::Done);
        let local = h.message(a, id).unwrap();
        assert!(local.keywords.contains(&kw(Keyword::NOTJUNK)) && !local.keywords.contains(&kw(Keyword::JUNK)));
        assert_eq!(local.mailboxes.iter().copied().collect::<Vec<_>>(), vec![inbox], "{flavor:?}");

        server.st().offline = false;
        h.sync(a).await;
        assert_eq!(h.pending(a), 0);
        let on_server = server.msg(key).unwrap();
        assert!(on_server.keywords.contains(&kw(Keyword::NOTJUNK)) && !on_server.keywords.contains(&kw(Keyword::JUNK)));
        assert_eq!(on_server.boxes, vec![server.mailbox(inbox_name(flavor))], "{flavor:?}");
    }
}

/// spam-phishing-defense › Cảnh báo người gửi bên ngoài tổ chức.
#[tokio::test(flavor = "multi_thread")]
async fn sender_outside_the_organisation_carries_an_external_warning() {
    let h = Harness::new();
    let (server, a) = account(&h, Flavor::Jmap).await;
    server.deliver(raw("Đối tác <partner@gmail.com>", "Hop dong", "", "<p>Gửi hợp đồng</p>"), &["Inbox"], at(T0 - HOUR_MS));
    server.deliver(raw("Phòng đào tạo <pdt@mail.company.edu.vn>", "Lich hoc", "", "<p>Lịch học</p>"), &["Inbox"], at(T0 - HOUR_MS));
    server.deliver(raw("Cô Hoa <hoa@partner.vn>", "Du an", "", "<p>Dự án</p>"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;

    // Default organisation: the account's own domain.
    assert_eq!(
        h.query(Query::SecurityPolicy { account: a }).await,
        QueryResult::SecurityPolicy { policy: SecurityPolicy { organization_domains: vec!["company.edu.vn".into()], authserv_id: None, ..SecurityPolicy::default() } }
    );
    let external = read(&h, a, inbox_message(&h, a, "Hop dong")).await;
    assert_eq!(external.warnings, vec![PhishingWarning::ExternalSender { sender_domain: "gmail.com".into() }]);
    assert!(read(&h, a, inbox_message(&h, a, "Lich hoc")).await.warnings.is_empty(), "subdomain is internal");
    assert!(!read(&h, a, inbox_message(&h, a, "Du an")).await.warnings.is_empty());

    // A configured list replaces the default.
    let policy = SecurityPolicy { organization_domains: vec!["Company.edu.vn".into(), "partner.vn".into()], authserv_id: None, ..SecurityPolicy::default() };
    h.exec(Command::SetSecurityPolicy { account: a, policy }).await;
    assert!(read(&h, a, inbox_message(&h, a, "Du an")).await.warnings.is_empty());
    assert_eq!(read(&h, a, inbox_message(&h, a, "Hop dong")).await.warnings.len(), 1);
    assert_eq!(
        h.try_exec(Command::SetSecurityPolicy {
            account: a,
            policy: SecurityPolicy { organization_domains: vec!["not a domain!".into()], authserv_id: None, ..SecurityPolicy::default() }
        })
        .await,
        Err(ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Address })
    );
}

/// The name of a sender already in the inbox, on somebody's public mailbox.
#[tokio::test(flavor = "multi_thread")]
async fn a_known_sender_name_from_a_public_mailbox_carries_a_warning() {
    let h = Harness::new();
    let me = "an@gmail.com";
    let server = FakeServer::new(Flavor::Gmail, me);
    let a = h.add(me, Flavor::Gmail.provider(), &server).await;
    let inbox = inbox_name(Flavor::Gmail);
    server.deliver(raw("TikTok <noreply@account.tiktok.com>", "Real", "", "<p>Hi</p>"), &[inbox], at(T0 - HOUR_MS));
    server.deliver(raw("TikTok <someone@gmail.com>", "Fake", "", "<p>Hi</p>"), &[inbox], at(T0));
    h.sync(a).await;
    assert!(read(&h, a, inbox_message(&h, a, "Real")).await.warnings.is_empty());
    assert_eq!(
        read(&h, a, inbox_message(&h, a, "Fake")).await.warnings,
        vec![PhishingWarning::KnownNameOtherAddress {
            name: "TikTok".into(),
            known: "noreply@account.tiktok.com".into(),
            actual: "someone@gmail.com".into(),
        }]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn personal_gmail_skips_only_the_implicit_external_label() {
    let h = Harness::new();
    let me = "an@Gmail.com";
    let server = FakeServer::new(Flavor::Gmail, me);
    let a = h.add(me, Flavor::Gmail.provider(), &server).await;
    let inbox = inbox_name(Flavor::Gmail);
    server.deliver(raw("news@partner.example", "News", "", "<p>News</p>"), &[inbox], at(T0 - HOUR_MS));
    server.deliver(raw("news@gmai1.com", "Lookalike", "", "<p>News</p>"), &[inbox], at(T0));
    h.sync(a).await;
    let news = inbox_message(&h, a, "News");
    assert_eq!(h.query(Query::SecurityPolicy { account: a }).await, QueryResult::SecurityPolicy { policy: SecurityPolicy::default() });
    assert!(read(&h, a, news).await.warnings.is_empty());
    let lookalike = read(&h, a, inbox_message(&h, a, "Lookalike")).await;
    assert!(matches!(lookalike.warnings.as_slice(), [PhishingWarning::HomographDomain { .. }]));

    let policy = SecurityPolicy { organization_domains: vec!["gmail.com".into()], authserv_id: None, ..SecurityPolicy::default() };
    h.exec(Command::SetSecurityPolicy { account: a, policy }).await;
    assert!(matches!(read(&h, a, news).await.warnings.as_slice(), [PhishingWarning::ExternalSender { .. }]));
    h.exec(Command::SetSecurityPolicy { account: a, policy: SecurityPolicy::default() }).await;
    assert!(read(&h, a, news).await.warnings.is_empty());
}

const LIST_HEADERS: &str = "List-Unsubscribe: <mailto:unsub@lists.example?subject=unsubscribe>, <https://lists.example/unsub/123>\r\n\
List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n";

/// spam-phishing-defense › Hủy đăng ký bản tin bằng RFC 8058 One-Click và vô hiệu hóa trên thư Junk.
#[tokio::test(flavor = "multi_thread")]
async fn one_click_unsubscribe_only_on_confirm_never_in_junk() {
    let client = Arc::new(RecordingUnsubscribe::default());
    let h = Harness::with_unsubscribe(client.clone());
    let (server, a) = account(&h, Flavor::Jmap).await;
    server.deliver(raw("Bản tin <news@lists.example>", "Ban tin thang 12", LIST_HEADERS, "<p>Tin</p>"), &["Inbox"], at(T0 - HOUR_MS));
    server.deliver(raw("Spam <x@lists.example>", "Trung thuong", LIST_HEADERS, "<p>Spam</p>"), &["Junk"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let newsletter = inbox_message(&h, a, "Ban tin thang 12");
    let spam = h.by_subject(a, h.role(a, MailboxRole::Junk), "Trung thuong").id;

    // Opening either message never calls anything.
    let view = read(&h, a, newsletter).await;
    assert_eq!(view.unsubscribe, Some(UnsubscribeOption::OneClick { url: "https://lists.example/unsub/123".into() }));
    assert_eq!(read(&h, a, spam).await.unsubscribe, None, "no option in Junk");
    assert!(client.0.lock().unwrap().is_empty());

    // In Junk: refused even when asked.
    assert_eq!(
        h.try_exec(Command::Unsubscribe { account: a, message: spam }).await,
        Err(ErrorCode::UnsubscribeUnavailable { reason: UnsubscribeBlock::InJunk })
    );
    assert!(client.0.lock().unwrap().is_empty());

    // Confirmed on the legitimate newsletter: exactly one HTTPS POST.
    assert_eq!(h.exec(Command::Unsubscribe { account: a, message: newsletter }).await, CommandResult::Done);
    assert_eq!(*client.0.lock().unwrap(), vec!["https://lists.example/unsub/123".to_owned()]);

    // A message the user just reported is treated as Junk at once.
    server.deliver(raw("Bản tin <news@lists.example>", "Ban tin 2", LIST_HEADERS, "<p>Tin</p>"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let second = inbox_message(&h, a, "Ban tin 2");
    h.exec(Command::ReportMessage { account: a, message: second, kind: ReportKind::Spam }).await;
    assert_eq!(
        h.try_exec(Command::Unsubscribe { account: a, message: second }).await,
        Err(ErrorCode::UnsubscribeUnavailable { reason: UnsubscribeBlock::InJunk })
    );
    assert_eq!(client.0.lock().unwrap().len(), 1);
}

/// Unsubscribing is refused on `dmarc=fail` from the account's own server, and a forged
/// `Authentication-Results` below it changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn dmarc_failure_hides_unsubscribe_and_is_reported() {
    let client = Arc::new(RecordingUnsubscribe::default());
    let h = Harness::with_unsubscribe(client.clone());
    let (server, a) = account(&h, Flavor::Jmap).await;
    let failing = format!(
        "Authentication-Results: mx.company.edu.vn; dmarc=fail header.from=lists.example\r\n\
         Authentication-Results: forged.example; dmarc=pass\r\n{LIST_HEADERS}"
    );
    server.deliver(raw("Bản tin <news@lists.example>", "Gia mao", &failing, "<p>x</p>"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let id = inbox_message(&h, a, "Gia mao");
    // Without a trusted authserv-id, no verdict is read.
    assert_eq!(read(&h, a, id).await.auth_warnings, Vec::<AuthWarning>::new());

    let policy = SecurityPolicy { organization_domains: Vec::new(), authserv_id: Some("MX.company.edu.vn".into()), ..SecurityPolicy::default() };
    h.exec(Command::SetSecurityPolicy { account: a, policy }).await;
    let view = read(&h, a, id).await;
    assert_eq!(view.auth_warnings, vec![AuthWarning::DmarcFail]);
    assert_eq!(view.unsubscribe, None);
    assert_eq!(
        h.try_exec(Command::Unsubscribe { account: a, message: id }).await,
        Err(ErrorCode::UnsubscribeUnavailable { reason: UnsubscribeBlock::DmarcFail })
    );
    assert!(client.0.lock().unwrap().is_empty());
}

/// Without one-click support the `mailto:` alternative becomes a draft, nothing is sent.
#[tokio::test(flavor = "multi_thread")]
async fn mailto_unsubscribe_creates_a_draft_and_sends_nothing() {
    let h = Harness::new();
    let (server, a) = account(&h, Flavor::Jmap).await;
    server.deliver(raw("Bản tin <news@lists.example>", "Ban tin", LIST_HEADERS, "<p>Tin</p>"), &["Inbox"], at(T0 - HOUR_MS));
    server.deliver(raw("Lan <lan@company.edu.vn>", "Khong co danh sach", "", "<p>x</p>"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let id = inbox_message(&h, a, "Ban tin");
    assert_eq!(
        read(&h, a, id).await.unsubscribe,
        Some(UnsubscribeOption::Mailto { uri: "mailto:unsub@lists.example?subject=unsubscribe".into() })
    );
    let CommandResult::Draft { draft } = h.exec(Command::Unsubscribe { account: a, message: id }).await else { panic!() };
    assert_eq!(draft.content.to.iter().map(|t| t.addr.as_str()).collect::<Vec<_>>(), ["unsub@lists.example"]);
    assert_eq!(draft.content.subject, "unsubscribe");
    assert!(draft.outbox.is_none(), "a draft for the user to send, not a sent message");
    assert!(server.st().submitted.is_empty());

    let plain = inbox_message(&h, a, "Khong co danh sach");
    assert_eq!(
        h.try_exec(Command::Unsubscribe { account: a, message: plain }).await,
        Err(ErrorCode::UnsubscribeUnavailable { reason: UnsubscribeBlock::NotOffered })
    );
}
