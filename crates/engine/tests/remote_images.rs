//! email-messaging › Safe HTML Rendering: the "Ảnh từ xa" setting, per-sender lists, and the
//! Junk rule, through the engine facade (fake server, hand-written messages).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::Arc;

use support::{FakeServer, Flavor, HOUR_MS, Harness, T0};
use vietmail_core_types::{AccountId, DisplayBlock, ImageState, MailboxRole, MessageId, UtcTimestamp};
use vietmail_engine::{
    Command, CommandResult, MessageView, Query, QueryResult, RemoteImagesMode, RemoteImagesStatus, ReportKind, SecurityPolicy,
};

const ME: &str = "an@gmail.com";
const SHOP: &str = "news@shop.example";
const PASS: &str = "Authentication-Results: mx.google.com; dkim=pass header.i=@shop.example; \
                    spf=pass smtp.mailfrom=shop.example; dmarc=pass (p=NONE) header.from=shop.example\r\n";

fn raw(subject: &str, auth: &str) -> Vec<u8> {
    format!(
        "{auth}From: Shop <{SHOP}>\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{subject}@x>\r\n\
         Date: Tue, 8 Dec 2026 08:00:00 +0700\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
         <p>Sale <img src=\"https://cdn.shop.example/a.png\"></p>\r\n"
    )
    .into_bytes()
}

async fn setup() -> (Harness, Arc<FakeServer>, AccountId) {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Gmail, ME);
    let a = h.add(ME, Flavor::Gmail.provider(), &server).await;
    (h, server, a)
}

async fn deliver(h: &Harness, server: &FakeServer, a: AccountId, subject: &str, auth: &str) -> MessageId {
    server.deliver(raw(subject, auth), &["INBOX"], UtcTimestamp::from_millis(T0 - HOUR_MS));
    h.sync(a).await;
    h.by_subject(a, h.role(a, MailboxRole::Inbox), subject).id
}

async fn read(h: &Harness, account: AccountId, message: MessageId) -> MessageView {
    match h.exec(Command::ReadMessage { account, message }).await {
        CommandResult::Reading { view } => *view,
        other => panic!("{other:?}"),
    }
}

fn states(blocks: &[DisplayBlock]) -> Vec<ImageState> {
    vietmail_html_blocks::images(blocks).into_iter().map(|(_, s)| s).collect()
}

async fn set_mode(h: &Harness, a: AccountId, mode: RemoteImagesMode) {
    let QueryResult::SecurityPolicy { policy } = h.query(Query::SecurityPolicy { account: a }).await else { panic!() };
    let policy = SecurityPolicy { remote_images: mode, ..policy };
    assert_eq!(h.exec(Command::SetSecurityPolicy { account: a, policy }).await, CommandResult::Done);
}

async fn mode(h: &Harness, a: AccountId) -> RemoteImagesMode {
    let QueryResult::SecurityPolicy { policy } = h.query(Query::SecurityPolicy { account: a }).await else { panic!() };
    policy.remote_images
}

#[tokio::test(flavor = "multi_thread")]
async fn hidden_by_default_and_always_shows_once_set() {
    let (h, server, a) = setup().await;
    let id = deliver(&h, &server, a, "Sale", "").await;
    assert_eq!(mode(&h, a).await, RemoteImagesMode::Ask, "default");
    let view = read(&h, a, id).await;
    assert_eq!(view.remote_images.status, RemoteImagesStatus::Ask);
    assert_eq!(states(&view.blocks), [ImageState::Blocked]);

    set_mode(&h, a, RemoteImagesMode::Always).await;
    assert_eq!(mode(&h, a).await, RemoteImagesMode::Always, "setting persisted");
    let view = read(&h, a, id).await;
    assert_eq!(view.remote_images.status, RemoteImagesStatus::Shown);
    assert_eq!(states(&view.blocks), [ImageState::RemoteAllowed]);

    set_mode(&h, a, RemoteImagesMode::Ask).await;
    assert_eq!(read(&h, a, id).await.remote_images.status, RemoteImagesStatus::Ask);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allowed_sender_shows_only_when_gmail_vouches_for_it() {
    let (h, server, a) = setup().await;
    let signed = deliver(&h, &server, a, "Signed", PASS).await;
    let forged = deliver(&h, &server, a, "Forged", "Authentication-Results: mx.google.com; spf=softfail; dmarc=fail header.from=shop.example\r\n").await;
    set_mode(&h, a, RemoteImagesMode::Ask).await;
    h.exec(Command::AllowRemoteImages { account: a, sender: "News@Shop.example".into(), allow: true }).await;

    let view = read(&h, a, signed).await;
    assert!(view.remote_images.sender_allowed && view.remote_images.sender_vouched);
    assert_eq!(view.remote_images.status, RemoteImagesStatus::Shown);
    assert_eq!(states(&view.blocks), [ImageState::RemoteAllowed]);

    let view = read(&h, a, forged).await;
    assert!(view.remote_images.sender_allowed && !view.remote_images.sender_vouched);
    assert_eq!(view.remote_images.status, RemoteImagesStatus::Ask, "unauthenticated: the allow is ignored");
    assert_eq!(states(&view.blocks), [ImageState::Blocked]);
}

#[tokio::test(flavor = "multi_thread")]
async fn never_from_this_sender_blocks_even_on_always() {
    let (h, server, a) = setup().await;
    let id = deliver(&h, &server, a, "Sale", PASS).await;
    h.exec(Command::AllowRemoteImages { account: a, sender: SHOP.into(), allow: false }).await;
    let view = read(&h, a, id).await;
    assert_eq!(view.remote_images.status, RemoteImagesStatus::SenderBlocked);
    assert!(!view.remote_images.sender_allowed);
    assert_eq!(states(&view.blocks), [ImageState::Blocked]);
    // "Always" replaces "never".
    h.exec(Command::AllowRemoteImages { account: a, sender: SHOP.into(), allow: true }).await;
    assert_eq!(read(&h, a, id).await.remote_images.status, RemoteImagesStatus::Shown);
}

#[tokio::test(flavor = "multi_thread")]
async fn junk_never_loads_whatever_the_setting_or_list() {
    let (h, server, a) = setup().await;
    let id = deliver(&h, &server, a, "Sale", PASS).await;
    h.exec(Command::AllowRemoteImages { account: a, sender: SHOP.into(), allow: true }).await;
    h.exec(Command::ReportMessage { account: a, message: id, kind: ReportKind::Spam }).await;
    for m in [RemoteImagesMode::Always, RemoteImagesMode::Ask] {
        set_mode(&h, a, m).await;
        let view = read(&h, a, id).await;
        assert_eq!(view.remote_images.status, RemoteImagesStatus::Never);
        assert_eq!(states(&view.blocks), [ImageState::Blocked]);
    }
}
