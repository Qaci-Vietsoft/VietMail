//! PKCE account enrollment against real loopback TLS transports.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

#[path = "../../net/tests/support/mod.rs"]
mod support;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde_json::{Value, json};
use support::{HttpRequest, Pki, Transcript, listen, rule, serve_https, serve_imap, write};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vietmail_core_types::{EmailAddress, ErrorCode, ProviderKind, UtcTimestamp};
use vietmail_host::seed::MemorySecrets;
use vietmail_host::{
    EndpointConfig, Host, HostOptions, NewOAuthAccount, OAuthConfig, SERVERS_FILE, ServerConfig, TlsMode,
};
use vietmail_net::oauth::challenge_for;
use vietmail_platform_win::token_vault::TokenVault;
use vietmail_ports::{BrowserLauncher, SecretKey, SecretKind, SecretStore};
use zeroize::Zeroizing;

const USER: &str = "alice@company.example";

#[derive(Clone, Default)]
struct Browser(Arc<Mutex<Option<HashMap<String, String>>>>);

impl BrowserLauncher for Browser {
    fn open_url(&self, url: &str) -> Result<(), ErrorCode> {
        let query: HashMap<String, String> = url::Url::parse(url).unwrap().query_pairs().into_owned().collect();
        let redirect = url::Url::parse(&query["redirect_uri"]).unwrap();
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["client_id"], "desktop-client");
        assert_eq!(query["login_hint"], USER);
        let state = query["state"].clone();
        *self.0.lock().unwrap() = Some(query);
        tokio::spawn(async move {
            let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).await.unwrap();
            socket
                .write_all(
                    format!("GET /?code=browser-grant&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes(),
                )
                .await
                .unwrap();
            socket.read_to_end(&mut Vec::new()).await.unwrap();
        });
        Ok(())
    }
}

fn form(request: &HttpRequest) -> HashMap<String, String> {
    assert_eq!((request.method.as_str(), request.path.as_str()), ("POST", "/token"));
    url::form_urlencoded::parse(&request.body).into_owned().collect()
}

fn accept_code(form: &HashMap<String, String>, browser: &Browser) {
    assert_eq!(form["code"], "browser-grant");
    let browser = browser.0.lock().unwrap();
    let query = browser.as_ref().unwrap();
    assert_eq!(form["client_id"], query["client_id"]);
    assert_eq!(form["redirect_uri"], query["redirect_uri"]);
    assert_eq!(challenge_for(&form["code_verifier"]), query["code_challenge"]);
}

fn config(port: u16) -> OAuthConfig {
    OAuthConfig {
        client_id: "desktop-client".into(),
        auth_endpoint: format!("https://localhost:{port}/authorize"),
        token_endpoint: format!("https://localhost:{port}/token"),
        scopes: vec!["mail".into(), "offline_access".into()],
        redirect_port: None,
    }
}

fn options(dir: &Path, secrets: &Arc<MemorySecrets>, pki: &Pki) -> HostOptions {
    HostOptions {
        data_dir: dir.to_owned(),
        secrets: Arc::clone(secrets) as _,
        crypto: None,
        trust: pki.trust(),
        background: false,
    }
}

fn jmap_session(port: u16) -> Value {
    json!({
        "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}},
        "accounts": {"a1": {"name": USER, "isPersonal": true, "isReadOnly": false, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}},
        "primaryAccounts": {"urn:ietf:params:jmap:mail": "a1"}, "username": USER,
        "apiUrl": format!("https://localhost:{port}/api"),
        "uploadUrl": format!("https://localhost:{port}/upload/{{accountId}}"),
        "downloadUrl": format!("https://localhost:{port}/download/{{accountId}}/{{blobId}}/{{name}}"),
        "eventSourceUrl": format!("https://localhost:{port}/events"),
        "state": "s1"
    })
}

#[tokio::test]
async fn pkce_jmap_enrollment_persists_the_grant_and_rotates_an_expired_grant_after_restart() {
    let pki = Pki::new();
    let (listener, port) = listen().await;
    let browser = Browser::default();
    let server_browser = browser.clone();
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&events);
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), move |request| {
        if request.path == "/session" {
            let auth = request.header("authorization").unwrap_or_default();
            observed.lock().unwrap().push(auth.to_owned());
            assert!(matches!(auth, "Bearer access-first" | "Bearer access-second"));
            return (200, jmap_session(port).to_string());
        }
        let form = form(&request);
        assert_eq!(form["client_secret"], "desktop-private-value");
        let grant = &form["grant_type"];
        observed.lock().unwrap().push(grant.clone());
        match grant.as_str() {
            "authorization_code" => {
                accept_code(&form, &server_browser);
                (200, r#"{"access_token":"access-first","refresh_token":"refresh-first","expires_in":3600}"#.into())
            }
            "refresh_token" => {
                assert_eq!(form["refresh_token"], "refresh-first");
                (200, r#"{"access_token":"access-second","refresh_token":"refresh-second","expires_in":3600}"#.into())
            }
            _ => panic!("unexpected grant"),
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options(dir.path(), &secrets, &pki)).await.unwrap();
    let oauth = config(port);
    let account = host
        .add_account_oauth(
            NewOAuthAccount {
                address: EmailAddress::new(USER),
                provider: ProviderKind::Stalwart,
                server: ServerConfig::Jmap {
                    session_url: format!("https://localhost:{port}/session"),
                    user: USER.into(),
                },
                oauth: oauth.clone(),
                client_secret: Some(Zeroizing::new("desktop-private-value".into())),
            },
            &browser,
        )
        .await
        .unwrap()
        .id;
    assert_eq!(host.oauth_configs().unwrap().get(&account), Some(&oauth));
    assert_eq!(*events.lock().unwrap(), ["authorization_code", "Bearer access-first"]);
    let path = dir.path().join(SERVERS_FILE);
    let config = std::fs::read_to_string(path).unwrap();
    assert!(config.contains("desktop-client") && config.contains("\"oauth\""));
    for secret in ["access-first", "refresh-first", "desktop-private-value"] {
        assert!(!config.contains(secret));
    }
    let vault = TokenVault::new(Arc::clone(&secrets) as _, dir.path());
    let grant = || -> Value {
        let secret = secrets.get(&SecretKey { account, kind: SecretKind::OAuthSession }).unwrap().unwrap();
        serde_json::from_slice(&secret).unwrap()
    };
    let mut expired = grant();
    assert_eq!(expired["access"], "access-first");
    assert_eq!(expired["refresh"], "refresh-first");
    // Advance the persisted grant past expiry without a wall-clock delay.
    expired["expires_at"] = json!(UtcTimestamp::from_millis(0));
    drop(host);
    vault.save_oauth_session(account, &serde_json::to_vec(&expired).unwrap()).unwrap();

    let reopened = Host::open(options(dir.path(), &secrets, &pki)).await.unwrap();
    assert!(reopened.attach_errors().is_empty(), "{:?}", reopened.attach_errors());
    assert_eq!(
        *events.lock().unwrap(),
        ["authorization_code", "Bearer access-first", "refresh_token", "Bearer access-second"]
    );
    assert_eq!(grant()["access"], "access-second");
    assert_eq!(grant()["refresh"], "refresh-second");
    reopened.remove_account(account, true).await.unwrap();
    assert!(vault.load_oauth_session(account).unwrap().is_none());
    assert!(reopened.oauth_configs().unwrap().is_empty());
}

#[tokio::test]
async fn pkce_imap_enrollment_authenticates_with_xoauth2_and_a_refreshed_access_token() {
    let pki = Pki::new();
    let (listener, port) = listen().await;
    let browser = Browser::default();
    let server_browser = browser.clone();
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), move |request| {
        let form = form(&request);
        if form["grant_type"] == "authorization_code" {
            accept_code(&form, &server_browser);
            (200, r#"{"access_token":"expired-at","refresh_token":"imap-refresh","expires_in":0}"#.into())
        } else {
            assert_eq!(form["grant_type"], "refresh_token");
            assert_eq!(form["refresh_token"], "imap-refresh");
            (200, r#"{"access_token":"imap-fresh-at","expires_in":3600}"#.into())
        }
    });
    let (listener, imap_port) = listen().await;
    let acceptor = pki.acceptor(&[]);
    let transcript = Transcript::default();
    let observed = transcript.clone();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let caps = "* CAPABILITY IMAP4rev1 AUTH=XOAUTH2 SASL-IR\r\n";
        write(&mut tls, "* OK test server\r\n").await;
        serve_imap(
            &mut tls,
            &[rule("CAPABILITY", caps, "OK capabilities"), rule("AUTHENTICATE XOAUTH2 ", "", "OK authenticated")],
            &observed,
        )
        .await;
    });
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options(dir.path(), &secrets, &pki)).await.unwrap();
    let endpoint = |port| EndpointConfig { host: "localhost".into(), port, tls: TlsMode::Tls };
    let record = host
        .add_account_oauth(
            NewOAuthAccount {
                address: EmailAddress::new(USER),
                provider: ProviderKind::Gmail,
                server: ServerConfig::Imap {
                    imap: endpoint(imap_port),
                    smtp: endpoint(9),
                    managesieve: None,
                    user: USER.into(),
                },
                oauth: config(port),
                client_secret: None,
            },
            &browser,
        )
        .await
        .unwrap();
    let wire = transcript.text();
    let auth_line =
        wire.lines().find_map(|line| line.split_once("AUTHENTICATE XOAUTH2 ").map(|(_, payload)| payload)).unwrap();
    let plain = base64::engine::general_purpose::STANDARD.decode(auth_line).unwrap();
    assert_eq!(plain, format!("user={USER}\x01auth=Bearer imap-fresh-at\x01\x01").as_bytes());
    let vault = TokenVault::new(Arc::clone(&secrets) as _, dir.path());
    let raw = vault.load_oauth_session(record.id).unwrap().unwrap();
    let saved: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(saved["access"], "imap-fresh-at");
    assert_eq!(saved["refresh"], "imap-refresh");
    server.abort();
}
