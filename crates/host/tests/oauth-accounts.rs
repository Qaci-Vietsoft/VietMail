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
use vietmail_core_types::OAuthFailure;
use vietmail_core_types::{EmailAddress, ErrorCode, ProviderKind, UtcTimestamp};
use vietmail_host::seed::MemorySecrets;
use vietmail_host::{
    EndpointConfig, GOOGLE_CLIENT_ID_VAR, GOOGLE_CLIENT_SECRET_VAR, GOOGLE_OAUTH_FILE, GmailServers, GoogleOAuthConfig,
    Host, HostOptions, NewOAuthAccount, OAuthConfig, SERVERS_FILE, ServerConfig, TlsMode, import_google_oauth_file,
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
        spell_checker: None,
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

/// A `client_secret_*.json` as Google Cloud Console downloads it for a "Desktop app" client.
const CONSOLE_JSON: &str = r#"{"installed":{"client_id":"123-abc.apps.googleusercontent.com","project_id":"vietmail-demo","auth_uri":"https://accounts.google.com/o/oauth2/auth","token_uri":"https://oauth2.googleapis.com/token","auth_provider_x509_cert_url":"https://www.googleapis.com/oauth2/v1/certs","client_secret":"GOCSPX-console-value","redirect_uris":["http://localhost"]}}"#;

fn no_env(_: &str) -> Option<std::ffi::OsString> {
    None
}

/// multi-account › 1-click Google: the client comes from Google Cloud Console's JSON, a flat
/// JSON object, or the environment (which wins).
#[test]
fn the_google_client_loads_from_console_json_flat_json_or_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(GoogleOAuthConfig::load_with(dir.path(), no_env).unwrap(), None);

    std::fs::write(dir.path().join(GOOGLE_OAUTH_FILE), CONSOLE_JSON).unwrap();
    let console = GoogleOAuthConfig::load_with(dir.path(), no_env).unwrap().unwrap();
    assert_eq!(console.client_id, "123-abc.apps.googleusercontent.com");
    assert_eq!(console.client_secret.as_deref().map(String::as_str), Some("GOCSPX-console-value"));
    assert_eq!(console.auth_uri, "https://accounts.google.com/o/oauth2/auth");
    assert_eq!(console.token_uri, "https://oauth2.googleapis.com/token");
    assert_eq!(console.userinfo_uri, "https://openidconnect.googleapis.com/v1/userinfo");
    assert!(!format!("{console:?}").contains("GOCSPX"), "Debug never shows the secret");

    let flat = GoogleOAuthConfig::parse(br#"{"client_id":" flat-id ","client_secret":""}"#).unwrap();
    assert_eq!((flat.client_id.as_str(), flat.client_secret.is_none()), ("flat-id", true));
    assert_eq!(flat.auth_uri, "https://accounts.google.com/o/oauth2/v2/auth");

    let env = |key: &str| match key {
        GOOGLE_CLIENT_ID_VAR => Some("env-id.apps.googleusercontent.com".into()),
        GOOGLE_CLIENT_SECRET_VAR => Some("env-secret".into()),
        _ => None,
    };
    let overridden = GoogleOAuthConfig::load_with(dir.path(), env).unwrap().unwrap();
    assert_eq!(overridden.client_id, "env-id.apps.googleusercontent.com");
    assert_eq!(overridden.client_secret.as_deref().map(String::as_str), Some("env-secret"));
    assert_eq!(overridden.auth_uri, console.auth_uri, "the file's endpoints are kept");

    let empty = tempfile::tempdir().unwrap();
    let only_id = |key: &str| (key == GOOGLE_CLIENT_ID_VAR).then(|| "only-id".into());
    let env_only = GoogleOAuthConfig::load_with(empty.path(), only_id).unwrap().unwrap();
    assert_eq!((env_only.client_id.as_str(), env_only.client_secret.is_none()), ("only-id", true));
    let blank = |key: &str| (key == GOOGLE_CLIENT_ID_VAR).then(|| "  ".into());
    assert_eq!(GoogleOAuthConfig::load_with(empty.path(), blank).unwrap(), None);

    let invalid = ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Server };
    for bad in [
        &b"not json"[..],
        br#"{"web":{"client_id":"web-id","client_secret":"x"}}"#,
        br#"{"installed":{"client_secret":"x"}}"#,
        br#"{"client_id":"id","token_uri":"http://oauth2.googleapis.com/token"}"#,
        br#"{"client_id":"two words"}"#,
    ] {
        assert_eq!(GoogleOAuthConfig::parse(bad), Err(invalid.clone()), "{}", String::from_utf8_lossy(bad));
    }
    std::fs::write(dir.path().join(GOOGLE_OAUTH_FILE), "{").unwrap();
    assert_eq!(GoogleOAuthConfig::load_with(dir.path(), no_env), Err(invalid));
}

/// multi-account › 1-click Google: a downloaded client file is checked, then saved to the data
/// directory; a bad file leaves nothing behind.
#[tokio::test]
async fn a_downloaded_client_file_is_imported_into_the_data_directory() {
    let downloads = tempfile::tempdir().unwrap();
    let source = downloads.path().join("client_secret_123-abc.apps.googleusercontent.com.json");
    std::fs::write(&source, CONSOLE_JSON).unwrap();
    let bad = downloads.path().join("broken.json");
    std::fs::write(&bad, br#"{"installed":{"client_secret":"x"}}"#).unwrap();
    let huge = downloads.path().join("huge.json");
    std::fs::write(&huge, vec![b' '; 70 * 1024]).unwrap();

    let data = tempfile::tempdir().unwrap();
    let target = data.path().join(GOOGLE_OAUTH_FILE);
    for rejected in [&bad, &huge] {
        assert!(import_google_oauth_file(data.path(), rejected).is_err());
        assert!(!target.exists());
    }
    assert!(import_google_oauth_file(data.path(), &downloads.path().join("missing.json")).is_err());

    let pki = Pki::new();
    let secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options(data.path(), &secrets, &pki)).await.unwrap();
    let imported = host.import_google_oauth(&source).unwrap();
    assert_eq!(imported.client_id, "123-abc.apps.googleusercontent.com");
    let reloaded = GoogleOAuthConfig::load_with(data.path(), no_env).unwrap().unwrap();
    assert_eq!(reloaded, imported);
    let saved: Value = serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
    assert_eq!(saved["installed"]["client_id"], "123-abc.apps.googleusercontent.com");
    assert!(!data.path().join("google-oauth.json.tmp").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    }
    if std::env::var_os(GOOGLE_CLIENT_ID_VAR).is_none() {
        assert_eq!(host.google_oauth_config().unwrap(), Some(imported));
    }
}

/// The system browser for the Google sign-in: checks the request, then answers on loopback.
#[derive(Clone, Default)]
struct GoogleBrowser(Arc<Mutex<Option<HashMap<String, String>>>>, Option<&'static str>);

impl BrowserLauncher for GoogleBrowser {
    fn open_url(&self, url: &str) -> Result<(), ErrorCode> {
        let query: HashMap<String, String> = url::Url::parse(url).unwrap().query_pairs().into_owned().collect();
        assert_eq!(query["client_id"], "google-desktop.apps.googleusercontent.com");
        assert_eq!(query["scope"], "https://mail.google.com/ openid email profile");
        assert_eq!(query["prompt"], "select_account consent");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query.get("login_hint").map(String::as_str), self.1);
        assert!(!url.contains("GOCSPX"), "the secret only goes to the token endpoint");
        let redirect = url::Url::parse(&query["redirect_uri"]).unwrap();
        let state = query["state"].clone();
        *self.0.lock().unwrap() = Some(query);
        tokio::spawn(async move {
            let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).await.unwrap();
            let request = format!("GET /?code=google-grant&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n");
            socket.write_all(request.as_bytes()).await.unwrap();
            socket.read_to_end(&mut Vec::new()).await.unwrap();
        });
        Ok(())
    }
}

fn google_client(port: u16) -> GoogleOAuthConfig {
    let mut config = GoogleOAuthConfig::new(
        "google-desktop.apps.googleusercontent.com",
        Some(Zeroizing::new("GOCSPX-desktop-value".into())),
    );
    config.auth_uri = format!("https://localhost:{port}/o/oauth2/v2/auth");
    config.token_uri = format!("https://localhost:{port}/token");
    config.userinfo_uri = format!("https://localhost:{port}/v1/userinfo");
    config
}

/// Token and user-info endpoints over loopback TLS; `email` is what user-info reports for the
/// first access token.
fn serve_google(
    pki: &Pki,
    listener: tokio::net::TcpListener,
    browser: &GoogleBrowser,
    userinfo: Value,
) -> Arc<Mutex<Vec<String>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&events);
    let browser = browser.clone();
    serve_https(listener, pki.acceptor(&[b"http/1.1"]), move |request| {
        if request.path == "/v1/userinfo" {
            assert_eq!(request.method, "GET");
            assert_eq!(request.header("authorization"), Some("Bearer google-first"));
            observed.lock().unwrap().push("userinfo".into());
            return (200, userinfo.to_string());
        }
        let form = form(&request);
        assert_eq!(form["client_id"], "google-desktop.apps.googleusercontent.com");
        assert_eq!(form["client_secret"], "GOCSPX-desktop-value");
        observed.lock().unwrap().push(form["grant_type"].clone());
        if form["grant_type"] == "authorization_code" {
            assert_eq!(form["code"], "google-grant");
            let query = browser.0.lock().unwrap();
            let query = query.as_ref().unwrap();
            assert_eq!(form["redirect_uri"], query["redirect_uri"]);
            assert_eq!(challenge_for(&form["code_verifier"]), query["code_challenge"]);
            // No id_token: the address comes from the user-info endpoint.
            (200, r#"{"access_token":"google-first","refresh_token":"google-refresh","expires_in":0,"token_type":"Bearer","scope":"https://mail.google.com/ openid email profile"}"#.into())
        } else {
            assert_eq!(form["refresh_token"], "google-refresh");
            (200, r#"{"access_token":"google-fresh","expires_in":3599,"token_type":"Bearer"}"#.into())
        }
    });
    events
}

/// multi-account › 1-click Google: one click signs in, finds the Gmail address, configures Gmail
/// IMAP/SMTP with XOAUTH2, keeps the grant and the client secret in the vault, and refreshes.
#[tokio::test]
async fn one_click_google_sign_in_discovers_the_gmail_address_and_connects_with_xoauth2() {
    const GMAIL: &str = "an.nguyen@gmail.com";
    let pki = Pki::new();
    let (listener, port) = listen().await;
    let browser = GoogleBrowser::default();
    let events = serve_google(&pki, listener, &browser, json!({"sub": "1", "email": GMAIL, "email_verified": true}));
    let (listener, imap_port) = listen().await;
    let acceptor = pki.acceptor(&[]);
    let transcript = Transcript::default();
    let observed = transcript.clone();
    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let (tcp, _) = listener.accept().await.unwrap();
            // The old IMAP session stays open until its replacement authenticates.
            let acceptor = acceptor.clone();
            let observed = observed.clone();
            tokio::spawn(async move {
                let mut tls = acceptor.accept(tcp).await.unwrap();
                let caps = "* CAPABILITY IMAP4rev1 AUTH=XOAUTH2 SASL-IR\r\n";
                write(&mut tls, "* OK test server\r\n").await;
                serve_imap(
                    &mut tls,
                    &[
                        rule("CAPABILITY", caps, "OK capabilities"),
                        rule("AUTHENTICATE XOAUTH2 ", "", "OK authenticated"),
                    ],
                    &observed,
                )
                .await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options(dir.path(), &secrets, &pki)).await.unwrap();
    let servers = GmailServers {
        imap: EndpointConfig { host: "localhost".into(), port: imap_port, tls: TlsMode::Tls },
        smtp: EndpointConfig { host: "localhost".into(), port: 9, tls: TlsMode::Tls },
    };
    let record = host.add_google_account_with(&google_client(port), &servers, &browser).await.unwrap();

    assert_eq!(record.address.addr, GMAIL);
    assert_eq!(record.provider, ProviderKind::Gmail);
    assert_eq!(*events.lock().unwrap(), ["authorization_code", "userinfo", "refresh_token"]);
    let wire = transcript.text();
    let auth_line =
        wire.lines().find_map(|line| line.split_once("AUTHENTICATE XOAUTH2 ").map(|(_, payload)| payload)).unwrap();
    let plain = base64::engine::general_purpose::STANDARD.decode(auth_line).unwrap();
    assert_eq!(plain, format!("user={GMAIL}\x01auth=Bearer google-fresh\x01\x01").as_bytes());

    let configured = host.servers().unwrap();
    let ServerConfig::Imap { imap, smtp, user, managesieve } = &configured[&record.id] else { panic!("IMAP account") };
    assert_eq!((user.as_str(), imap, smtp, managesieve), (GMAIL, &servers.imap, &servers.smtp, &None));
    let oauth = &host.oauth_configs().unwrap()[&record.id];
    assert_eq!(oauth.scopes, ["https://mail.google.com/", "openid", "email", "profile"]);
    let file = std::fs::read_to_string(dir.path().join(SERVERS_FILE)).unwrap();
    for secret in ["GOCSPX-desktop-value", "google-first", "google-fresh", "google-refresh"] {
        assert!(!file.contains(secret), "{secret} stays out of servers.json");
    }
    let vault = TokenVault::new(Arc::clone(&secrets) as _, dir.path());
    let saved: Value = serde_json::from_slice(&vault.load_oauth_session(record.id).unwrap().unwrap()).unwrap();
    assert_eq!(saved["access"], "google-fresh");
    assert_eq!(saved["refresh"], "google-refresh");
    assert_eq!(saved["client_secret"], "GOCSPX-desktop-value");
    let (listener, other_port) = listen().await;
    let reconnect = GoogleBrowser(Default::default(), Some(GMAIL));
    let other = serve_google(
        &pki,
        listener,
        &reconnect,
        json!({"sub": "2", "email": "other@gmail.com", "email_verified": true}),
    );
    let error = host
        .reconnect_google_account_with(record.id, &google_client(other_port), &servers, &reconnect)
        .await
        .unwrap_err();
    assert_eq!(error, ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Account });
    assert_eq!(*other.lock().unwrap(), ["authorization_code", "userinfo"]);
    assert_eq!(std::fs::read_to_string(dir.path().join(SERVERS_FILE)).unwrap(), file);
    let retained = vault.load_oauth_session(record.id).unwrap().unwrap();
    assert!(serde_json::from_slice::<Value>(&retained).unwrap() == saved);

    let again = host.add_google_account_with(&google_client(port), &servers, &browser).await.unwrap();
    assert_eq!(again.id, record.id);
    let hinted = GoogleBrowser(Arc::clone(&browser.0), Some(GMAIL));
    let renewed = host.reconnect_google_account_with(record.id, &google_client(port), &servers, &hinted).await.unwrap();
    assert_eq!(renewed.id, record.id);
    assert_eq!(host.servers().unwrap().len(), 1);
    let before = std::fs::read(dir.path().join(SERVERS_FILE)).unwrap();
    let previous = vault.load_oauth_session(record.id).unwrap().unwrap();
    let (listener, failed_port) = listen().await;
    let failed =
        GmailServers { imap: EndpointConfig { port: failed_port, ..servers.imap.clone() }, smtp: servers.smtp.clone() };
    let disconnect = tokio::spawn(async move { drop(listener.accept().await.unwrap()) });
    assert!(host.add_google_account_with(&google_client(port), &failed, &browser).await.is_err());
    tokio::time::timeout(std::time::Duration::from_secs(5), disconnect).await.unwrap().unwrap();
    assert_eq!(std::fs::read(dir.path().join(SERVERS_FILE)).unwrap(), before);
    let restored = vault.load_oauth_session(record.id).unwrap().unwrap();
    assert!(restored == previous);
    server.abort();
}

/// multi-account › 1-click Google: without a verified address nothing is added.
#[tokio::test]
async fn google_sign_in_without_a_verified_address_adds_nothing() {
    let pki = Pki::new();
    let (listener, port) = listen().await;
    let browser = GoogleBrowser::default();
    let events =
        serve_google(&pki, listener, &browser, json!({"sub": "1", "email": "an@gmail.com", "email_verified": false}));
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let host = Host::open(options(dir.path(), &secrets, &pki)).await.unwrap();
    let error =
        host.add_google_account_with(&google_client(port), &GmailServers::default(), &browser).await.unwrap_err();
    assert_eq!(error, ErrorCode::OAuthFailed { reason: OAuthFailure::InvalidResponse });
    assert_eq!(*events.lock().unwrap(), ["authorization_code", "userinfo"]);
    assert!(host.servers().unwrap().is_empty());
    match host.engine().query(vietmail_engine::Query::Accounts).await.unwrap() {
        vietmail_engine::QueryResult::Accounts { accounts } => assert!(accounts.is_empty()),
        other => panic!("{other:?}"),
    }
    if host.google_oauth_config().unwrap().is_none() {
        let missing = host.add_google_account(&browser).await.unwrap_err();
        assert_eq!(missing, ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Server });
    }
}

#[test]
fn google_client_prefers_environment_then_data_then_executable() {
    let data = tempfile::tempdir().unwrap();
    let exe = tempfile::tempdir().unwrap();
    let load = || GoogleOAuthConfig::load_from(data.path(), Some(exe.path()), false, no_env);
    assert!(load().unwrap().is_none());
    std::fs::write(exe.path().join(GOOGLE_OAUTH_FILE), br#"{"installed":{"client_id":"portable"}}"#).unwrap();
    assert_eq!(load().unwrap().unwrap().client_id, "portable");
    let path = data.path().join(GOOGLE_OAUTH_FILE);
    std::fs::write(&path, br#"{"client_id":"profile"}"#).unwrap();
    assert_eq!(load().unwrap().unwrap().client_id, "profile");
    std::fs::write(path, b"invalid").unwrap();
    assert!(load().is_err(), "a corrupt profile must not silently switch clients");
    let env = GoogleOAuthConfig::load_from(data.path(), Some(exe.path()), false, |key| {
        (key == GOOGLE_CLIENT_ID_VAR).then(|| "environment".into())
    });
    assert_eq!(env.unwrap().unwrap().client_id, "environment");
}
