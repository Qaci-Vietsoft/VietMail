//! An account without a connected server (the desktop's offline sample mailbox): folders,
//! templates and signatures are managed on this device, and nothing is refused as "no
//! network". System folders and connected accounts keep their usual rules.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use support::{FakeServer, Flavor, Harness};
use vietmail_core_types::{
    AccountId, AccountRecord, EmailAddress, ErrorCode, MailboxId, MailboxRole, ProviderKind, ServerMailboxRef,
};
use vietmail_engine::{Command, CommandResult, Draft, DraftContent, DraftKind, Query, QueryResult, SignatureBlock, Signatures};
use vietmail_ports::{MailStore, MailboxRecord, StoreMutation};

/// Seeds an account the way the desktop's sample mailbox is seeded: stored, never attached.
fn offline_account(h: &Harness) -> AccountId {
    let record = AccountRecord::new(EmailAddress::new("an.nguyen@vietsoft.vn"), ProviderKind::GenericImap);
    let account = record.id;
    h.store.put_account(record).unwrap();
    let txn = [
        (MailboxRole::Inbox, "INBOX"),
        (MailboxRole::Drafts, "Drafts"),
        (MailboxRole::Sent, "Sent"),
        (MailboxRole::Junk, "Junk"),
        (MailboxRole::Trash, "Trash"),
        (MailboxRole::Archive, "Archive"),
    ]
    .into_iter()
    .map(|(role, name)| StoreMutation::UpsertMailbox {
        mailbox: MailboxRecord {
            id: MailboxId::new(),
            name: name.into(),
            parent: None,
            role: Some(role),
            server: Some(ServerMailboxRef::Imap { name: name.into(), delimiter: Some('/') }),
            rights: None,
        },
    })
    .collect();
    h.store.apply(account, txn).unwrap();
    account
}

fn sig(text: &str) -> SignatureBlock {
    SignatureBlock { text: text.into(), html: String::new() }
}

async fn create(h: &Harness, account: AccountId, kind: DraftKind) -> Draft {
    match h.exec(Command::CreateDraft { account, kind }).await {
        CommandResult::Draft { draft } => *draft,
        other => panic!("{other:?}"),
    }
}

async fn new_folder(h: &Harness, account: AccountId, name: &str, parent: Option<MailboxId>) -> MailboxId {
    match h.exec(Command::CreateFolder { account, name: name.into(), parent }).await {
        CommandResult::Mailbox { mailbox } => mailbox,
        other => panic!("{other:?}"),
    }
}

async fn body_text(h: &Harness, account: AccountId, draft: &Draft) -> String {
    let CommandResult::Body { raw } = h.exec(Command::LoadBody { account, message: draft.message.unwrap() }).await else { panic!() };
    vietmail_mime_codec::parse(&raw, &vietmail_mime_codec::ParseLimits::default()).unwrap().text_body.unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_are_created_renamed_moved_and_deleted_locally_without_a_server() {
    let h = Harness::new();
    let a = offline_account(&h);

    let project = new_folder(&h, a, "Dự án 2027", None).await;
    let rec = h.mailboxes(a).into_iter().find(|m| m.id == project).unwrap();
    assert_eq!(rec.name, "Dự án 2027");
    assert_eq!(rec.server, None, "kept on this device only");
    assert_eq!(rec.role, None);

    // A sibling with the same name is refused; an empty name too.
    assert!(matches!(
        h.try_exec(Command::CreateFolder { account: a, name: "Dự án 2027".into(), parent: None }).await,
        Err(ErrorCode::InvalidInput { .. })
    ));
    assert!(h.try_exec(Command::CreateFolder { account: a, name: "  ".into(), parent: None }).await.is_err());

    let child = new_folder(&h, a, "Hợp đồng", Some(project)).await;
    h.exec(Command::RenameFolder { account: a, mailbox: project, name: "Dự án 2028".into() }).await;
    assert_eq!(h.mailbox_named(a, "Dự án 2028"), project);
    // A folder cannot move under its own child.
    assert!(h.try_exec(Command::MoveFolder { account: a, mailbox: project, parent: Some(child) }).await.is_err());
    h.exec(Command::MoveFolder { account: a, mailbox: child, parent: None }).await;
    assert_eq!(h.mailboxes(a).into_iter().find(|m| m.id == child).unwrap().parent, None);

    // System folders stay protected.
    let inbox = h.role(a, MailboxRole::Inbox);
    assert!(matches!(
        h.try_exec(Command::RenameFolder { account: a, mailbox: inbox, name: "Thư đến".into() }).await,
        Err(ErrorCode::SystemFolderProtected { .. })
    ));
    assert!(matches!(
        h.try_exec(Command::DeleteFolder { account: a, mailbox: inbox }).await,
        Err(ErrorCode::SystemFolderProtected { .. })
    ));

    h.exec(Command::DeleteFolder { account: a, mailbox: child }).await;
    h.exec(Command::DeleteFolder { account: a, mailbox: project }).await;
    assert!(h.mailboxes(a).iter().all(|m| m.id != project && m.id != child));
    assert_eq!(h.pending(a), 0, "nothing queued for a server");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_template_is_saved_locally_and_reused_without_a_server() {
    let h = Harness::new();
    let a = offline_account(&h);
    h.exec(Command::SetSignatures { account: a, signatures: Signatures { new_message: Some(sig("An Nguyễn")), reply_forward: None } })
        .await;

    let content = DraftContent {
        subject: "Xin phép nghỉ học".into(),
        text: "Kính gửi thầy, em xin phép nghỉ học.".into(),
        signature: Some(sig("An Nguyễn")),
        ..DraftContent::default()
    };
    let saved = h.exec(Command::SaveTemplate { account: a, content }).await;
    assert!(matches!(saved, CommandResult::Message { .. }));

    let templates = h.mailboxes(a).into_iter().find(|m| m.role == Some(MailboxRole::Templates)).unwrap();
    assert_eq!(templates.server, None);
    let QueryResult::Messages { messages } = h.query(Query::Templates { account: a }).await else { panic!() };
    assert_eq!(messages.len(), 1, "shown under \"Mẫu của tôi\"");
    assert_eq!(messages[0].subject, "Xin phép nghỉ học");

    // A second template reuses the folder.
    h.exec(Command::SaveTemplate { account: a, content: DraftContent { subject: "Mẫu 2".into(), ..DraftContent::default() } }).await;
    assert_eq!(h.mailboxes(a).iter().filter(|m| m.role == Some(MailboxRole::Templates)).count(), 1);

    let draft = create(&h, a, DraftKind::FromTemplate { template: messages[0].id }).await;
    assert_eq!(draft.content.subject, "Xin phép nghỉ học");
    assert!(draft.content.text.contains("em xin phép nghỉ học"));
    assert!(!draft.content.text.contains("An Nguyễn"), "the template does not bake the signature in");
    assert_eq!(draft.content.signature, Some(sig("An Nguyễn")), "the account's signature is added once");
    assert_eq!(body_text(&h, a, &draft).await.matches("An Nguy").count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_signature_is_in_every_new_blank_draft() {
    let h = Harness::new();
    let a = offline_account(&h);
    let saved = h
        .exec(Command::SetSignatures {
            account: a,
            signatures: Signatures { new_message: Some(sig("An Nguyễn\nPhòng Kinh doanh")), reply_forward: Some(sig("An")) },
        })
        .await;
    assert_eq!(saved, CommandResult::SignaturesSaved { pushed: false }, "kept on this device");
    let QueryResult::Signatures { signatures } = h.query(Query::Signatures { account: a }).await else { panic!() };
    assert_eq!(signatures.new_message, Some(sig("An Nguyễn\nPhòng Kinh doanh")));

    for _ in 0..2 {
        let draft = create(&h, a, DraftKind::New).await;
        assert_eq!(draft.content.signature, Some(sig("An Nguyễn\nPhòng Kinh doanh")));
        assert!(!draft.signature_edited);
        let body = body_text(&h, a, &draft).await;
        assert!(body.contains("-- \n") || body.contains("-- \r\n"), "RFC 3676 separator before the signature: {body:?}");
        assert!(body.contains("Kinh doanh"));
    }

    // The user's edit is kept and marks the signature as edited.
    let draft = create(&h, a, DraftKind::New).await;
    let mut content = draft.content.clone();
    content.signature = Some(sig("An — gửi từ máy tính"));
    let CommandResult::Draft { draft } = h.exec(Command::UpdateDraft { account: a, draft: draft.id, content }).await else { panic!() };
    assert!(draft.signature_edited);
    assert_eq!(draft.content.signature, Some(sig("An — gửi từ máy tính")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_account_still_creates_folders_on_its_server() {
    let h = Harness::new();
    let server = FakeServer::new(Flavor::Imap, "me@home.example");
    let a = h.add("me@home.example", Flavor::Imap.provider(), &server).await;
    h.sync(a).await;
    let id = new_folder(&h, a, "Khách hàng", None).await;
    let rec = h.mailboxes(a).into_iter().find(|m| m.id == id).unwrap();
    assert!(rec.server.is_some(), "created on the server");

    // A folder that only exists locally is renamed and removed locally, and survives sync.
    let local = MailboxRecord { id: MailboxId::new(), name: "Cục bộ".into(), parent: None, role: None, server: None, rights: None };
    h.store.apply(a, vec![StoreMutation::UpsertMailbox { mailbox: local.clone() }]).unwrap();
    h.exec(Command::RenameFolder { account: a, mailbox: local.id, name: "Cục bộ 2".into() }).await;
    h.sync(a).await;
    assert_eq!(h.mailbox_named(a, "Cục bộ 2"), local.id);
    h.exec(Command::DeleteFolder { account: a, mailbox: local.id }).await;
    assert!(h.mailboxes(a).iter().all(|m| m.id != local.id));
}
