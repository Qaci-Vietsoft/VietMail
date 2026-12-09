//! The composition root: accounts survive a restart, a refused set-up leaves nothing behind,
//! and the password only ever reaches the secret store.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use vietmail_core_types::{AccountId, EmailAddress, ErrorCode, InputField, ProviderKind};
use vietmail_engine::{AccountStatus, Query, QueryResult};
use vietmail_host::seed::MemorySecrets;
use vietmail_host::{EndpointConfig, Host, HostOptions, NewAccount, SERVERS_FILE, ServerConfig, TlsMode};
use vietmail_net::tls::TrustAnchors;
use vietmail_ports::SecretStore;
use zeroize::Zeroizing;

const PASSWORD: &str = "mật-khẩu-ứng-dụng-42";

fn options(dir: &std::path::Path, secrets: &Arc<MemorySecrets>) -> HostOptions {
    HostOptions {
        data_dir: dir.to_owned(),
        secrets: Arc::clone(secrets) as Arc<dyn SecretStore>,
        crypto: None,
        trust: TrustAnchors::Platform,
        background: false,
    }
}

/// A server nobody listens on: set-up works offline, sync waits for the network.
fn unreachable_imap() -> ServerConfig {
    let ep = |port| EndpointConfig { host: "127.0.0.1".into(), port, tls: TlsMode::Tls };
    ServerConfig::Imap { imap: ep(9), smtp: ep(9), managesieve: None, user: "an@company.edu.vn".into() }
}

fn new_account(server: ServerConfig, provider: ProviderKind) -> NewAccount {
    NewAccount {
        address: EmailAddress::new("an@company.edu.vn"),
        provider,
        server,
        password: Zeroizing::new(PASSWORD.into()),
    }
}

async fn accounts(host: &Host) -> Vec<(AccountId, AccountStatus)> {
    match host.engine().query(Query::Accounts).await.unwrap() {
        QueryResult::Accounts { accounts } => accounts.into_iter().map(|a| (a.record.id, a.status)).collect(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_added_offline_is_reconnected_after_a_restart_and_removed_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options(dir.path(), &secrets)).await.unwrap();
    let record = host.add_account(new_account(unreachable_imap(), ProviderKind::GenericImap)).await.unwrap();
    assert_eq!(accounts(&host).await, vec![(record.id, AccountStatus::Active)]);

    let on_disk = std::fs::read_to_string(dir.path().join(SERVERS_FILE)).unwrap();
    assert!(on_disk.contains("127.0.0.1") && !on_disk.contains(PASSWORD), "servers.json holds no secret");
    assert_eq!(secrets.all().len(), 1, "the password is in the secret store");
    drop(host);

    let host = Host::open(options(dir.path(), &secrets)).await.unwrap();
    assert!(host.attach_errors().is_empty(), "{:?}", host.attach_errors());
    assert_eq!(accounts(&host).await, vec![(record.id, AccountStatus::Active)], "reconnected from servers.json");

    host.remove_account(record.id, true).await.unwrap();
    assert!(accounts(&host).await.is_empty());
    assert!(host.servers().unwrap().is_empty());
    assert!(secrets.all().is_empty(), "secrets gone with the account");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_can_never_work_is_refused_and_nothing_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options(dir.path(), &secrets)).await.unwrap();
    let refused = Err(ErrorCode::InvalidInput { field: InputField::Server });
    for (server, provider) in [
        (ServerConfig::Jmap { session_url: "http://mail.company.edu.vn/jmap".into(), user: "an".into() }, ProviderKind::Stalwart),
        (ServerConfig::Jmap { session_url: "https://mail.company.edu.vn/jmap".into(), user: "an".into() }, ProviderKind::Gmail),
        (unreachable_imap(), ProviderKind::Stalwart),
        (ServerConfig::Imap {
            imap: EndpointConfig { host: "".into(), port: 993, tls: TlsMode::Tls },
            smtp: EndpointConfig { host: "smtp.x".into(), port: 465, tls: TlsMode::Tls },
            managesieve: None,
            user: "an".into(),
        }, ProviderKind::GenericImap),
    ] {
        assert_eq!(host.add_account(new_account(server, provider)).await.map(|r| r.id), refused);
    }
    assert!(accounts(&host).await.is_empty());
    assert!(secrets.all().is_empty());
    assert!(host.servers().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_servers_file_is_reported_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(SERVERS_FILE), b"{not json").unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    assert_eq!(Host::open(options(dir.path(), &secrets)).await.err(), Some(ErrorCode::StorageCorrupted));
    assert_eq!(std::fs::read(dir.path().join(SERVERS_FILE)).unwrap(), b"{not json");
}
