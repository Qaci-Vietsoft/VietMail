//! Re-entering an app password: the server checks it first, a refused one changes nothing, an
//! accepted one replaces the stored secret and survives a restart under the same account id.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

#[path = "../../net/tests/support/mod.rs"]
mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use support::{Pki, Transcript, listen, read_line, write};
use vietmail_core_types::{AccountId, EmailAddress, ErrorCode, InputField, ProviderKind};
use vietmail_engine::{AccountStatus, Query, QueryResult};
use vietmail_host::seed::MemorySecrets;
use vietmail_host::{EndpointConfig, Host, HostOptions, NewAccount, ServerConfig, TlsMode};
use vietmail_ports::{SecretKey, SecretKind, SecretStore};
use zeroize::Zeroizing;

const USER: &str = "an@company.edu.vn";

fn options(dir: &Path, secrets: &Arc<MemorySecrets>, pki: &Pki) -> HostOptions {
    HostOptions {
        data_dir: dir.to_owned(),
        secrets: Arc::clone(secrets) as _,
        crypto: None,
        trust: pki.trust(),
        background: false,
        spell_checker: None,
    }
}

/// An IMAP server that signs in only the passwords in `accepted` (checked per connection).
fn serve(listener: tokio::net::TcpListener, pki: &Pki, accepted: Arc<Mutex<Vec<&'static str>>>) {
    let acceptor = pki.acceptor(&[]);
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else { return };
            let (acceptor, accepted) = (acceptor.clone(), Arc::clone(&accepted));
            tokio::spawn(async move {
                let Ok(mut s) = acceptor.accept(tcp).await else { return };
                let transcript = Transcript::default();
                write(&mut s, "* OK test server\r\n").await;
                while let Some(line) = read_line(&mut s, &transcript).await {
                    let mut words = line.split_whitespace();
                    let (Some(tag), Some(cmd)) = (words.next(), words.next()) else { continue };
                    let reply = match cmd.to_ascii_uppercase().as_str() {
                        "CAPABILITY" => format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n"),
                        "LOGIN" => {
                            let password = words.nth(1).unwrap_or_default().trim_matches('"');
                            if accepted.lock().unwrap().contains(&password) {
                                format!("{tag} OK signed in\r\n")
                            } else {
                                format!("{tag} NO [AUTHENTICATIONFAILED] invalid credentials\r\n")
                            }
                        }
                        "LOGOUT" => {
                            write(&mut s, &format!("* BYE\r\n{tag} OK bye\r\n")).await;
                            return;
                        }
                        _ => format!("{tag} OK done\r\n"),
                    };
                    write(&mut s, &reply).await;
                }
            });
        }
    });
}

fn stored(secrets: &MemorySecrets, account: AccountId) -> String {
    let key = SecretKey { account, kind: SecretKind::Password };
    String::from_utf8(secrets.get(&key).unwrap().unwrap().to_vec()).unwrap()
}

async fn status(host: &Host, account: AccountId) -> AccountStatus {
    match host.engine().query(Query::Accounts).await.unwrap() {
        QueryResult::Accounts { accounts } => accounts.into_iter().find(|a| a.record.id == account).unwrap().status,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_app_password_is_checked_by_the_server_before_it_replaces_the_old_one() {
    let pki = Pki::new();
    let (listener, port) = listen().await;
    let accepted = Arc::new(Mutex::new(vec!["old-pass"]));
    serve(listener, &pki, Arc::clone(&accepted));
    let endpoint = |port| EndpointConfig { host: "localhost".into(), port, tls: TlsMode::Tls };
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options(dir.path(), &secrets, &pki)).await.unwrap();
    let record = host
        .add_account(NewAccount {
            address: EmailAddress::new(USER),
            provider: ProviderKind::GenericImap,
            server: ServerConfig::Imap { imap: endpoint(port), smtp: endpoint(9), managesieve: None, user: USER.into() },
            password: Zeroizing::new("old-pass".into()),
        })
        .await
        .unwrap();

    // The provider revoked the old password and issued a new one.
    *accepted.lock().unwrap() = vec!["new-pass"];
    let refused = host.update_password(record.id, Zeroizing::new("typo-pass".into())).await;
    assert_eq!(refused, Err(ErrorCode::AuthRequired { account: record.id }));
    assert_eq!(stored(&secrets, record.id), "old-pass", "a refused password changes nothing");

    host.update_password(record.id, Zeroizing::new("new-pass".into())).await.unwrap();
    assert_eq!(stored(&secrets, record.id), "new-pass");
    assert_eq!(secrets.all().len(), 1, "replaced, not added");
    assert_eq!(status(&host, record.id).await, AccountStatus::Active);
    let unknown = host.update_password(AccountId::new(), Zeroizing::new("new-pass".into())).await;
    assert_eq!(unknown, Err(ErrorCode::InvalidInput { field: InputField::Account }));
    drop(host);

    let host = Host::open(options(dir.path(), &secrets, &pki)).await.unwrap();
    assert!(host.attach_errors().is_empty(), "{:?}", host.attach_errors());
    assert_eq!(status(&host, record.id).await, AccountStatus::Active, "same account id after a restart");
}
