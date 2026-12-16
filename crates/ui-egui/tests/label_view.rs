//! Clicking a label under "Nhãn" asks the engine for the label's conversations across the
//! account (`Query::ThreadsByLabel`), not the open folder filtered on screen; the window opens
//! the mailbox with no V-Launcher wait (`Host::open_without_feco`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use vietmail_core_types::{MailboxRole, UtcTimestamp};
use vietmail_engine::{Command, Query, QueryResult, ThreadSort, ThreadView};
use vietmail_host::feco::FecoSessionStatus;
use vietmail_host::seed::MemorySecrets;
use vietmail_host::{Host, HostOptions};
use vietmail_net::tls::TrustAnchors;
use vietmail_ports::Page;
use vietmail_ui_egui::app::{Tag, thread_list_query};
use vietmail_ui_egui::sample::seed_if_empty;
use vietmail_ui_egui::veco::VecoState;

const ALL: Page = Page { offset: 0, limit: 100 };
const LABEL: &str = "Dự án Sao Mai";

async fn threads(host: &Host, query: Query) -> Vec<ThreadView> {
    match host.engine().query(query).await.unwrap() {
        QueryResult::Threads { threads, .. } => threads,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_label_lists_its_conversations_from_every_folder_but_junk() {
    let dir = tempfile::tempdir().unwrap();
    assert!(seed_if_empty(dir.path(), UtcTimestamp::from_millis(1_796_688_000_000)).unwrap());
    let host = Host::open_without_feco(HostOptions {
        data_dir: dir.path().to_owned(),
        secrets: Arc::new(MemorySecrets::default()),
        crypto: None,
        trust: TrustAnchors::Platform,
        background: false,
        spell_checker: None,
    })
    .await
    .unwrap();
    // The mailbox is usable before any sign-in: the header starts on the launch state.
    assert_eq!(host.feco_status(), FecoSessionStatus::Pending);
    assert_eq!(VecoState::from_status(&host.connect_feco_with(|_| None).await), VecoState::Standalone);

    let engine = host.engine();
    let QueryResult::Accounts { accounts } = engine.query(Query::Accounts).await.unwrap() else { panic!() };
    let account = accounts[0].record.id;
    let QueryResult::Mailboxes { mailboxes } = engine.query(Query::Mailboxes { account }).await.unwrap() else { panic!() };
    let folder = |role| mailboxes.iter().find(|m| m.record.role == Some(role)).unwrap().record.id;
    let first = |mailbox| async move {
        let QueryResult::Messages { messages } = engine.query(Query::Messages { account, mailbox, page: ALL }).await.unwrap()
        else {
            panic!()
        };
        messages.into_iter().next().unwrap()
    };
    let inbox = folder(MailboxRole::Inbox);
    let (in_inbox, in_sent, in_junk) =
        (first(inbox).await, first(folder(MailboxRole::Sent)).await, first(folder(MailboxRole::Junk)).await);
    for message in [&in_inbox, &in_sent, &in_junk] {
        let label = LABEL.to_owned();
        engine.execute(Command::AddLabel { account, message: message.id, label }).await.unwrap();
    }

    // No label open: the folder's conversations, on the chosen tab.
    let (tag, query) =
        thread_list_query(account, Some(inbox), None, ThreadSort::DateDesc, true, None, ALL).unwrap();
    assert_eq!(tag, Tag::Threads(account, inbox));
    assert!(matches!(query, Query::Threads { mailbox, pinned_first: true, .. } if mailbox == inbox));
    assert!(thread_list_query(account, None, None, ThreadSort::DateDesc, true, None, ALL).is_none());

    // A label open: the engine's account-wide label query, sort and pinned-first passed on.
    let (tag, query) =
        thread_list_query(account, Some(inbox), Some(LABEL), ThreadSort::DateAsc, false, None, ALL).unwrap();
    assert_eq!(tag, Tag::LabelThreads(account, LABEL.to_owned()));
    assert!(matches!(
        &query,
        Query::ThreadsByLabel { account: a, label, sort: ThreadSort::DateAsc, pinned_first: false, .. }
            if *a == account && label == LABEL
    ));
    let listed = threads(&host, query).await;
    let ids: Vec<_> = listed.iter().flat_map(|t| t.messages.iter().copied()).collect();
    assert!(ids.contains(&in_inbox.id) && ids.contains(&in_sent.id), "{listed:?}");
    assert!(!ids.contains(&in_junk.id), "Junk stays out of label views");
    let (_, newest_first) =
        thread_list_query(account, Some(inbox), Some(LABEL), ThreadSort::DateDesc, false, None, ALL).unwrap();
    let reversed: Vec<_> = threads(&host, newest_first).await.into_iter().map(|t| t.id).rev().collect();
    assert_eq!(reversed, listed.iter().map(|t| t.id).collect::<Vec<_>>());
}
