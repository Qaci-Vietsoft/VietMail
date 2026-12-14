//! Account sign-in and vault-backed OAuth grants, including the 1-click Google sign-in: the
//! desktop OAuth client comes from the environment, the data directory, beside the executable or
//! the build (the user never sets it up), and the Gmail address from the provider's OpenID
//! identity. Signing in again with a Gmail address VietMail already holds reconnects that account
//! (same id: its mail and drafts stay) instead of adding a second one.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use vietmail_core_types::{
    AccountId, AccountRecord, EmailAddress, ErrorCode, InputField, OAuthFailure, PlatformService, ProviderKind,
    UtcTimestamp,
};
use vietmail_net::auth::Credentials;
use vietmail_net::http::HttpClient;
use vietmail_net::oauth::{
    GOOGLE_AUTHORIZE_URL, GOOGLE_SCOPES, GOOGLE_TOKEN_URL, GOOGLE_USERINFO_URL, OAuthProvider, PkceSession,
    RefreshingTokens, TokenSet, authorization_url_with, exchange_code, parse_redirect, signed_in_email, token_expiry,
};
use vietmail_platform_win::token_vault::TokenVault;
use vietmail_ports::{BrowserLauncher, MailStore as _, SecretKey, SecretKind, SecretString};
use zeroize::Zeroizing;

use crate::servers::{self, StoredServer};
use crate::{EndpointConfig, Host, NETWORK_TIMEOUT, OAuthConfig, ServerConfig, TlsMode};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// How long one browser request on the loopback callback may take to arrive in full.
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest callback request read (the redirect is one short `GET` line and a few headers).
const MAX_CALLBACK_REQUEST: usize = 16 * 1024;

/// File in the data directory holding the Google desktop OAuth client.
pub const GOOGLE_OAUTH_FILE: &str = "google-oauth.json";
/// Environment variable naming the Google desktop client; overrides [`GOOGLE_OAUTH_FILE`].
pub const GOOGLE_CLIENT_ID_VAR: &str = "VIETMAIL_GOOGLE_CLIENT_ID";
/// Environment variable holding that client's installed-app secret (optional).
pub const GOOGLE_CLIENT_SECRET_VAR: &str = "VIETMAIL_GOOGLE_CLIENT_SECRET";
/// Largest client file read (Google's is under 1 KiB).
const MAX_CLIENT_FILE: u64 = 64 * 1024;

#[derive(Debug)]
enum Decision {
    Cancel,
    Commit,
}

/// One browser flow. Cancellation and the first persistent change must be mutually
/// exclusive because dropping the host future cannot stop the engine's attach task.
#[derive(Clone, Default)]
pub struct OAuthAttempt {
    decision: Arc<OnceLock<Decision>>,
    on_redirect: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for OAuthAttempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthAttempt").field("decision", &self.decision).finish_non_exhaustive()
    }
}

impl OAuthAttempt {
    /// Notify the desktop of a matching browser redirect before token exchange, without exposing the URL.
    #[must_use]
    pub fn with_redirect_handler(handler: impl Fn() + Send + Sync + 'static) -> Self {
        Self { on_redirect: Some(Arc::new(handler)), ..Self::default() }
    }

    /// Only the caller that wins cancellation may abort the task.
    #[must_use]
    pub fn cancel(&self) -> bool {
        self.decision.set(Decision::Cancel).is_ok()
    }

    /// The task must finish saving the account or restoring the previous session.
    #[must_use]
    pub fn committing(&self) -> bool {
        matches!(self.decision.get(), Some(Decision::Commit))
    }

    fn begin_commit(&self) -> Result<(), ErrorCode> {
        self.decision.set(Decision::Commit).map_err(|_| ErrorCode::OAuthFailed { reason: OAuthFailure::AccessDenied })
    }
}

fn bad_client() -> ErrorCode {
    ErrorCode::InvalidInput { field: InputField::Server }
}

/// The Google identity does not fit the account: another Gmail address than the one being
/// reconnected, or an account that is not a Gmail account of this user.
fn wrong_account() -> ErrorCode {
    ErrorCode::InvalidInput { field: InputField::Account }
}

/// Gmail addresses are case-insensitive; nothing else is normalised (a mismatch is refused, never
/// guessed at).
fn same_address(a: &EmailAddress, b: &EmailAddress) -> bool {
    a.addr.trim().eq_ignore_ascii_case(b.addr.trim())
}

/// A Gmail account of the user's own (not a shared mailbox mounted under one).
fn own_gmail(record: &AccountRecord) -> bool {
    record.provider == ProviderKind::Gmail && record.shared.is_none()
}

/// A Google "Desktop app" OAuth client. Google documents its secret as not confidential for
/// installed apps; it is still kept out of logs and `Debug`, and wiped when dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct GoogleOAuthConfig {
    pub client_id: String,
    pub client_secret: Option<SecretString>,
    pub auth_uri: String,
    pub token_uri: String,
    pub userinfo_uri: String,
}

impl std::fmt::Debug for GoogleOAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleOAuthConfig")
            .field("client_id", &self.client_id)
            .field("has_client_secret", &self.client_secret.is_some())
            .field("auth_uri", &self.auth_uri)
            .field("token_uri", &self.token_uri)
            .field("userinfo_uri", &self.userinfo_uri)
            .finish()
    }
}

fn zeroizing<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SecretString>, D::Error> {
    Option::<String>::deserialize(d).map(|secret| secret.map(Zeroizing::new))
}

/// The fields of a client, flat or under Google Cloud Console's `"installed"` key.
#[derive(Deserialize)]
struct ClientFields {
    client_id: Option<String>,
    #[serde(default, deserialize_with = "zeroizing")]
    client_secret: Option<SecretString>,
    auth_uri: Option<String>,
    token_uri: Option<String>,
    userinfo_uri: Option<String>,
}

#[derive(Deserialize)]
struct InstalledFile {
    installed: ClientFields,
}

#[derive(Serialize)]
struct InstalledOut<'a> {
    installed: FieldsOut<'a>,
}

#[derive(Serialize)]
struct FieldsOut<'a> {
    client_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret: Option<&'a str>,
    auth_uri: &'a str,
    token_uri: &'a str,
    userinfo_uri: &'a str,
}

/// An `https://` endpoint with a host and no user info or fragment.
fn https_endpoint(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    })
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

impl GoogleOAuthConfig {
    /// Google's own endpoints for `client_id`.
    #[must_use]
    pub fn new(client_id: &str, client_secret: Option<SecretString>) -> Self {
        Self {
            client_id: client_id.trim().to_owned(),
            client_secret: client_secret.filter(|secret| !secret.trim().is_empty()),
            auth_uri: GOOGLE_AUTHORIZE_URL.into(),
            token_uri: GOOGLE_TOKEN_URL.into(),
            userinfo_uri: GOOGLE_USERINFO_URL.into(),
        }
    }

    /// Reads a client: the `client_secret_*.json` downloaded from Google Cloud Console
    /// (`{"installed": {…}}`) or a flat `{"client_id": …, "client_secret": …}`. Missing endpoints
    /// are Google's.
    ///
    /// # Errors
    /// `invalid_input { server }` for malformed JSON, a missing client id (a "Web application"
    /// client has none under `installed`), or a non-`https://` endpoint.
    pub fn parse(bytes: &[u8]) -> Result<Self, ErrorCode> {
        let fields = serde_json::from_slice::<InstalledFile>(bytes)
            .map(|file| file.installed)
            .or_else(|_| serde_json::from_slice::<ClientFields>(bytes))
            .map_err(|_| bad_client())?;
        let client_id = non_empty(fields.client_id).ok_or_else(bad_client)?;
        let mut config = Self::new(&client_id, fields.client_secret);
        for (target, value) in [
            (&mut config.auth_uri, fields.auth_uri),
            (&mut config.token_uri, fields.token_uri),
            (&mut config.userinfo_uri, fields.userinfo_uri),
        ] {
            if let Some(value) = non_empty(value) {
                *target = value;
            }
        }
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ErrorCode> {
        let ok = !self.client_id.is_empty()
            && !self.client_id.chars().any(char::is_whitespace)
            && [&self.auth_uri, &self.token_uri, &self.userinfo_uri].into_iter().all(|uri| https_endpoint(uri));
        if ok { Ok(()) } else { Err(bad_client()) }
    }

    /// The client set up for `data_dir`: `VIETMAIL_GOOGLE_CLIENT_ID` (with
    /// `VIETMAIL_GOOGLE_CLIENT_SECRET`) when set, else `<data_dir>/google-oauth.json`, else
    /// `<exe_dir>/google-oauth.json` beside the executable, else compile-time bundled credentials;
    /// `None` when none are set.
    ///
    /// # Errors
    /// An unreadable or invalid [`GOOGLE_OAUTH_FILE`] when no environment client is set.
    pub fn load(data_dir: &Path) -> Result<Option<Self>, ErrorCode> {
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
        Self::load_from(data_dir, exe_dir.as_deref(), true, |key| std::env::var_os(key))
    }

    /// [`Self::load`] with the environment read through `read` (embedders, tests). The
    /// environment client keeps the file's endpoints when the file is readable.
    ///
    /// # Errors
    /// As [`Self::load`].
    pub fn load_with(data_dir: &Path, read: impl Fn(&str) -> Option<OsString>) -> Result<Option<Self>, ErrorCode> {
        Self::load_from(data_dir, None, false, read)
    }

    /// Loads Google OAuth config with explicit `exe_dir` fallback (for portable demo bundles) and
    /// optional compile-time bundled credentials (`option_env!`).
    ///
    /// # Errors
    /// As [`Self::load`].
    pub fn load_from(
        data_dir: &Path,
        exe_dir: Option<&Path>,
        allow_bundled: bool,
        read: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Option<Self>, ErrorCode> {
        let read_file = |dir: &Path| match std::fs::read(dir.join(GOOGLE_OAUTH_FILE)) {
            Ok(bytes) => Self::parse(&Zeroizing::new(bytes)).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        };
        let file = read_file(data_dir);
        let var = |key: &str| read(key).and_then(|v| v.into_string().ok()).and_then(|v| non_empty(Some(v)));
        if let Some(client_id) = var(GOOGLE_CLIENT_ID_VAR) {
            let secret = var(GOOGLE_CLIENT_SECRET_VAR).map(Zeroizing::new);
            let mut config = Self::new(&client_id, secret);
            if let Ok(Some(file)) = file {
                (config.auth_uri, config.token_uri, config.userinfo_uri) =
                    (file.auth_uri, file.token_uri, file.userinfo_uri);
            }
            config.validate()?;
            return Ok(Some(config));
        }
        match file {
            Ok(Some(config)) => return Ok(Some(config)),
            Err(e) => return Err(e),
            Ok(None) => {}
        }
        if let Some(dir) = exe_dir.filter(|dir| *dir != data_dir)
            && let Some(config) = read_file(dir)?
        {
            return Ok(Some(config));
        }
        if allow_bundled && let Some(client_id) = non_empty(option_env!("VIETMAIL_GOOGLE_CLIENT_ID").map(str::to_owned))
        {
            let secret = non_empty(option_env!("VIETMAIL_GOOGLE_CLIENT_SECRET").map(str::to_owned)).map(Zeroizing::new);
            let config = Self::new(&client_id, secret);
            config.validate()?;
            return Ok(Some(config));
        }
        Ok(None)
    }

    /// Writes the client to `data_dir` as [`GOOGLE_OAUTH_FILE`] (Google Cloud Console shape):
    /// a temporary file renamed over, readable by the owner only on Unix; on Windows the data
    /// directory sits in the user's own profile.
    fn save(&self, data_dir: &Path) -> Result<(), ErrorCode> {
        let out = InstalledOut {
            installed: FieldsOut {
                client_id: &self.client_id,
                client_secret: self.client_secret.as_ref().map(|secret| secret.as_str()),
                auth_uri: &self.auth_uri,
                token_uri: &self.token_uri,
                userinfo_uri: &self.userinfo_uri,
            },
        };
        let bytes = Zeroizing::new(serde_json::to_vec_pretty(&out).map_err(|_| bad_client())?);
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join(GOOGLE_OAUTH_FILE);
        let tmp = path.with_extension("json.tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options.open(&tmp).and_then(|mut file| {
            std::io::Write::write_all(&mut file, &bytes)?;
            file.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, &path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    fn provider(&self) -> OAuthProvider {
        OAuthProvider {
            authorize_url: self.auth_uri.clone(),
            token_url: self.token_uri.clone(),
            client_id: self.client_id.clone(),
            client_secret: self.client_secret.as_ref().map(|secret| secret.as_str().to_owned()),
            scopes: GOOGLE_SCOPES.map(Into::into).into(),
        }
    }

    /// What `servers.json` keeps of the client (never the secret).
    fn public(&self) -> OAuthConfig {
        OAuthConfig {
            client_id: self.client_id.clone(),
            auth_endpoint: self.auth_uri.clone(),
            token_endpoint: self.token_uri.clone(),
            scopes: GOOGLE_SCOPES.map(Into::into).into(),
            redirect_port: None,
        }
    }
}

/// Checks a downloaded `client_secret_*.json` and saves it as `<data_dir>/google-oauth.json`.
/// Nothing is written when the file is not a usable desktop client.
///
/// # Errors
/// `invalid_input { server }` for a file that is too large, malformed or not a desktop client
/// ([`GoogleOAuthConfig::parse`]); I/O errors.
pub fn import_google_oauth_file(data_dir: &Path, source: &Path) -> Result<GoogleOAuthConfig, ErrorCode> {
    let file = std::fs::File::open(source)?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_CLIENT_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() > usize::try_from(MAX_CLIENT_FILE).unwrap_or(usize::MAX) {
        return Err(bad_client());
    }
    let config = GoogleOAuthConfig::parse(&bytes)?;
    config.save(data_dir)?;
    Ok(config)
}

/// Gmail's IMAP and SMTP servers (implicit TLS on 993 and 465).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailServers {
    pub imap: EndpointConfig,
    pub smtp: EndpointConfig,
}

impl Default for GmailServers {
    fn default() -> Self {
        Self {
            imap: EndpointConfig { host: "imap.gmail.com".into(), port: 993, tls: TlsMode::Tls },
            smtp: EndpointConfig { host: "smtp.gmail.com".into(), port: 465, tls: TlsMode::Tls },
        }
    }
}

/// An account to authenticate in the system browser.
pub struct NewOAuthAccount {
    pub address: EmailAddress,
    pub provider: ProviderKind,
    pub server: ServerConfig,
    pub oauth: OAuthConfig,
    /// Only for providers that require a public desktop client's installed-app secret.
    pub client_secret: Option<SecretString>,
}

#[derive(Serialize)]
struct Grant<'a> {
    access: &'a str,
    refresh: &'a str,
    expires_at: UtcTimestamp,
    client_secret: Option<&'a str>,
}

#[derive(Deserialize)]
struct StoredGrant {
    access: String,
    refresh: String,
    expires_at: UtcTimestamp,
    client_secret: Option<String>,
}

fn save_grant(vault: &TokenVault, account: AccountId, grant: &Grant<'_>) -> Result<(), ErrorCode> {
    let encoded = Zeroizing::new(serde_json::to_vec(grant).map_err(|_| ErrorCode::StorageCorrupted)?);
    vault.save_oauth_session(account, &encoded)
}

/// The refresh token a new grant must carry (without it the account could not stay signed in).
fn refresh_token(tokens: &TokenSet) -> Result<&str, ErrorCode> {
    tokens
        .refresh_token
        .as_deref()
        .map(String::as_str)
        .filter(|token| !token.is_empty())
        .ok_or(ErrorCode::OAuthFailed { reason: OAuthFailure::InvalidResponse })
}

const CALLBACK_DONE: &str = "<!doctype html><meta charset=utf-8><title>VietMail</title><p>Đã nhận phản hồi. \
     Hãy quay lại VietMail để xem kết quả. / Return to VietMail to check the result.</p>";
const CALLBACK_FAILED: &str = "<!doctype html><meta charset=utf-8><title>VietMail</title><p>Đăng nhập không thành \
     công. Hãy quay lại VietMail để thử lại. / Sign-in failed. Return to VietMail to try again.</p>";
const CALLBACK_STALE: &str = "<!doctype html><meta charset=utf-8><title>VietMail</title><p>Trang đăng nhập này \
     thuộc một lần thử cũ và đã bị bỏ qua. Hãy dùng trang VietMail vừa mở. / This sign-in page is from an \
     earlier attempt and was ignored.</p>";

/// The loopback redirect of one browser sign-in (RFC 8252 §7.3), on a fresh port per attempt so
/// an earlier attempt's page can never reach a later one. A redirect whose `state` is not this
/// attempt's (a stale browser tab, a reload, a stray request) is answered and ignored: it can
/// neither finish nor fail the sign-in. Other paths (`/favicon.ico`) get 404.
struct Callback {
    listener: TcpListener,
    redirect_uri: String,
}

impl Callback {
    async fn bind(port: u16) -> Result<Self, ErrorCode> {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|_| ErrorCode::NetworkUnavailable)?;
        let port = listener.local_addr().map_err(|_| ErrorCode::NetworkUnavailable)?.port();
        Ok(Self { listener, redirect_uri: format!("http://127.0.0.1:{port}/") })
    }

    /// The authorization code of the redirect carrying `state`.
    ///
    /// # Errors
    /// `oauth_failed { timed_out }` after `timeout`; `{ access_denied }` when the user refused;
    /// `{ invalid_response }` for a malformed redirect of this attempt.
    async fn wait_for_code(
        &self,
        state: &str,
        timeout: Duration,
        attempt: &OAuthAttempt,
    ) -> Result<Zeroizing<String>, ErrorCode> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let Ok(Ok((mut socket, _))) = tokio::time::timeout_at(deadline, self.listener.accept()).await else {
                return Err(ErrorCode::OAuthFailed { reason: OAuthFailure::TimedOut });
            };
            let read_until = deadline.min(tokio::time::Instant::now() + CALLBACK_READ_TIMEOUT);
            let Ok(Some(target)) = tokio::time::timeout_at(read_until, request_target(&mut socket)).await else {
                continue;
            };
            if target.split('?').next() != Some("/") {
                let _ =
                    socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                continue;
            }
            let result = parse_redirect(&target, state);
            let stale = matches!(result, Err(ErrorCode::OAuthFailed { reason: OAuthFailure::StateMismatch }));
            let page = match (&result, stale) {
                (_, true) => CALLBACK_STALE,
                (Ok(_), _) => CALLBACK_DONE,
                (Err(_), _) => CALLBACK_FAILED,
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
                 Cache-Control: no-store\r\nConnection: close\r\n\r\n",
                page.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(page.as_bytes()).await;
            let _ = socket.shutdown().await;
            if !stale {
                if attempt.decision.get().is_none()
                    && let Some(handler) = &attempt.on_redirect
                {
                    handler();
                }
                return result;
            }
        }
    }
}

/// The request target of an HTTP/1.x `GET`, or `None` for anything else.
async fn request_target(socket: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 || buf.len() + n > MAX_CALLBACK_REQUEST {
            return None;
        }
        buf.extend_from_slice(chunk.get(..n)?);
    }
    let line = buf.split(|&b| b == b'\r').next()?;
    let mut parts = std::str::from_utf8(line).ok()?.split(' ');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("GET"), Some(target), Some(version)) if version.starts_with("HTTP/1.") => Some(target.to_owned()),
        _ => None,
    }
}

/// One browser sign-in: the redirect parameters beyond PKCE.
struct SignIn<'a> {
    redirect_port: Option<u16>,
    login_hint: Option<&'a str>,
    extra: &'a [(&'a str, &'a str)],
}

impl Host {
    /// Authenticates through the provider's PKCE browser flow, saves the grant, and attaches
    /// the backend. A failed attach removes the new account configuration and its secrets.
    ///
    /// # Errors
    /// Invalid server settings, OAuth failures, transport errors or vault errors.
    pub async fn add_account_oauth(
        &self,
        new: NewOAuthAccount,
        browser: &dyn BrowserLauncher,
    ) -> Result<AccountRecord, ErrorCode> {
        self.add_account_oauth_attempt(new, browser, &OAuthAttempt::default()).await
    }

    /// Like [`Self::add_account_oauth`], with a fresh cancellation handle for this request.
    ///
    /// # Errors
    /// As for [`Self::add_account_oauth`], or access denied if cancelled before saving.
    pub async fn add_account_oauth_attempt(
        &self,
        new: NewOAuthAccount,
        browser: &dyn BrowserLauncher,
        attempt: &OAuthAttempt,
    ) -> Result<AccountRecord, ErrorCode> {
        let NewOAuthAccount { address, provider, server, oauth, client_secret } = new;
        server.validate(provider)?;
        oauth.validate()?;
        let record = AccountRecord::new(address, provider);
        let provider = oauth.provider(client_secret.as_ref().map(|secret| secret.as_str().to_owned()));
        let sign_in = SignIn { redirect_port: oauth.redirect_port, login_hint: Some(server.user()), extra: &[] };
        let (tokens, now) = self.browser_sign_in(&provider, &sign_in, record.id, browser, attempt).await?;
        let _changes = self.account_changes.lock().await;
        attempt.begin_commit()?;
        self.enroll(record, StoredServer { server, oauth: Some(oauth) }, &tokens, now, client_secret.as_ref()).await
    }

    /// The Google client set up for this data directory ([`GoogleOAuthConfig::load`]).
    ///
    /// # Errors
    /// As [`GoogleOAuthConfig::load`].
    pub fn google_oauth_config(&self) -> Result<Option<GoogleOAuthConfig>, ErrorCode> {
        GoogleOAuthConfig::load(&self.data_dir)
    }

    /// Imports a downloaded `client_secret_*.json` into this data directory
    /// ([`import_google_oauth_file`]).
    ///
    /// # Errors
    /// As [`import_google_oauth_file`].
    pub fn import_google_oauth(&self, source: &Path) -> Result<GoogleOAuthConfig, ErrorCode> {
        import_google_oauth_file(&self.data_dir, source)
    }

    /// "Đăng nhập với Google": signs in with the configured Google client and adds the Gmail
    /// account it names, on Gmail's own servers (or reconnects it when VietMail holds it already).
    ///
    /// # Errors
    /// `invalid_input { server }` when no Google client is set up; as
    /// [`Host::add_google_account_with`].
    pub async fn add_google_account(&self, browser: &dyn BrowserLauncher) -> Result<AccountRecord, ErrorCode> {
        self.google_account_attempt(None, browser, &OAuthAttempt::default()).await
    }

    /// Signs in with Google (PKCE in the system browser, `prompt=select_account consent`), reads
    /// the Gmail address from the OpenID identity, and adds it as a Gmail account over `servers`
    /// with XOAUTH2. The grant and the client secret go to the vault; a failed attach keeps
    /// nothing.
    ///
    /// When VietMail already holds that Gmail address, the account is reconnected instead (as
    /// [`Host::reconnect_google_account_with`]): same id, its mail and drafts kept, no duplicate.
    ///
    /// # Errors
    /// OAuth failures (`oauth_failed { invalid_response }` when no verified address comes back),
    /// transport errors or vault errors.
    pub async fn add_google_account_with(
        &self,
        config: &GoogleOAuthConfig,
        servers: &GmailServers,
        browser: &dyn BrowserLauncher,
    ) -> Result<AccountRecord, ErrorCode> {
        self.google_sign_in(config, servers, browser, None, &OAuthAttempt::default()).await
    }

    /// "Đăng nhập lại với Google" for `account` (its grant was revoked, expired or lost): signs in
    /// with the configured Google client and keeps the account's id, mail and drafts.
    ///
    /// # Errors
    /// `invalid_input { server }` when no Google client is set up; as
    /// [`Host::reconnect_google_account_with`].
    pub async fn reconnect_google_account(
        &self,
        account: AccountId,
        browser: &dyn BrowserLauncher,
    ) -> Result<AccountRecord, ErrorCode> {
        self.google_account_attempt(Some(account), browser, &OAuthAttempt::default()).await
    }

    /// Add Gmail or reconnect the specified account, using a fresh attempt for each sign-in.
    /// Abort the future only if [`OAuthAttempt::cancel`] succeeds.
    ///
    /// # Errors
    /// As for [`Self::reconnect_google_account`], or access denied if cancelled before saving.
    pub async fn google_account_attempt(
        &self,
        account: Option<AccountId>,
        browser: &dyn BrowserLauncher,
        attempt: &OAuthAttempt,
    ) -> Result<AccountRecord, ErrorCode> {
        let config = self.google_oauth_config()?.ok_or_else(bad_client)?;
        let expected = account.map(|id| self.gmail_account(id)).transpose()?;
        self.google_sign_in(&config, &GmailServers::default(), browser, expected, attempt).await
    }

    /// Signs in with Google again for the Gmail `account` (the address is offered to Google as
    /// `login_hint`). Only the same verified Gmail address is accepted: the new grant replaces the
    /// old one in the vault and the account is attached again under its own id, so its mail,
    /// drafts and outbox stay. A sign-in failure, or another Google identity, changes nothing.
    ///
    /// # Errors
    /// `invalid_input { account }` when `account` is not one of the user's Gmail accounts or
    /// Google signed in another address; OAuth failures, transport errors or vault errors.
    pub async fn reconnect_google_account_with(
        &self,
        account: AccountId,
        config: &GoogleOAuthConfig,
        servers: &GmailServers,
        browser: &dyn BrowserLauncher,
    ) -> Result<AccountRecord, ErrorCode> {
        let expected = self.gmail_account(account)?;
        self.google_sign_in(config, servers, browser, Some(expected), &OAuthAttempt::default()).await
    }

    /// The user's own Gmail account `account`.
    fn gmail_account(&self, account: AccountId) -> Result<AccountRecord, ErrorCode> {
        self.store.accounts()?.into_iter().find(|r| r.id == account && own_gmail(r)).ok_or_else(wrong_account)
    }

    /// The Google sign-in behind adding and reconnecting: `expected` is the account being
    /// reconnected, whose address the signed-in identity must be.
    async fn google_sign_in(
        &self,
        config: &GoogleOAuthConfig,
        servers: &GmailServers,
        browser: &dyn BrowserLauncher,
        expected: Option<AccountRecord>,
        attempt: &OAuthAttempt,
    ) -> Result<AccountRecord, ErrorCode> {
        config.validate()?;
        let oauth = config.public();
        oauth.validate()?;
        let provider = config.provider();
        let account = expected.as_ref().map_or_else(AccountId::new, |record| record.id);
        let sign_in = SignIn {
            redirect_port: None,
            login_hint: expected.as_ref().map(|record| record.address.addr.as_str()),
            extra: &[("prompt", "select_account consent")],
        };
        let (tokens, now) = self.browser_sign_in(&provider, &sign_in, account, browser, attempt).await?;
        let http = HttpClient::new(&self.trust, NETWORK_TIMEOUT)?;
        let address = signed_in_email(&http, &tokens, &config.client_id, Some(&config.userinfo_uri)).await?;
        if expected.as_ref().is_some_and(|record| !same_address(&record.address, &address)) {
            // Another Google account was chosen: its grant is dropped, the account keeps its own.
            return Err(wrong_account());
        }
        let server = ServerConfig::Imap {
            imap: servers.imap.clone(),
            smtp: servers.smtp.clone(),
            managesieve: None,
            user: address.addr.clone(),
        };
        server.validate(ProviderKind::Gmail)?;
        let stored = StoredServer { server, oauth: Some(oauth) };
        let secret = config.client_secret.as_ref();
        let _changes = self.account_changes.lock().await;
        // Looked up under the lock: the account may have been removed or added meanwhile.
        let existing = self.store.accounts()?.into_iter().find(|r| match &expected {
            Some(expected) => r.id == expected.id && own_gmail(r),
            None => own_gmail(r) && same_address(&r.address, &address),
        });
        attempt.begin_commit()?;
        match (existing, expected) {
            (Some(record), _) => self.reenroll(record, stored, &tokens, now, secret).await,
            (None, Some(_)) => Err(wrong_account()),
            (None, None) => {
                let mut record = AccountRecord::new(address, ProviderKind::Gmail);
                record.id = account;
                self.enroll(record, stored, &tokens, now, secret).await
            }
        }
    }

    /// Whether the distributor configured a separate Gemini desktop client.
    #[must_use]
    pub fn gemini_available(&self) -> bool {
        self.ai.gemini_client().is_some()
    }

    /// Authorize Gemini without reading or changing the mailbox's Google credentials.
    ///
    /// # Errors
    /// Missing configuration, cancellation, OAuth, inference or secret storage failure.
    pub async fn link_gemini(
        &self,
        account: AccountId,
        model: String,
        browser: &dyn BrowserLauncher,
        attempt: &OAuthAttempt,
    ) -> Result<(), ErrorCode> {
        use vietmail_core_types::{AiProviderConfig, AiProviderKind, RequiredCapability};
        use vietmail_engine::{AiApiKey, Command, Query};

        let client = self.ai.gemini_client().ok_or(ErrorCode::CapabilityMissing {
            capability: RequiredCapability::AiAssistant,
        })?;
        let config = AiProviderConfig::new(AiProviderKind::GeminiOAuth, model.trim());
        config.validate()?;
        self.engine.query(Query::AiSettings { account }).await?;
        let sign_in = SignIn {
            redirect_port: None,
            login_hint: None,
            extra: &[("prompt", "select_account consent")],
        };
        let (tokens, _) = self.browser_sign_in(client.provider(), &sign_in, account, browser, attempt).await?;
        let grant = self.ai.verify_gemini(&config, refresh_token(&tokens)?).await?;
        let _changes = self.account_changes.lock().await;
        attempt.begin_commit()?;
        let api_key = Some(AiApiKey::new(grant.as_str().to_owned()));
        self.engine.execute(Command::ConfigureAi { account, config, api_key }).await?;
        Ok(())
    }

    async fn browser_sign_in(
        &self,
        provider: &OAuthProvider,
        sign_in: &SignIn<'_>,
        account: AccountId,
        browser: &dyn BrowserLauncher,
        attempt: &OAuthAttempt,
    ) -> Result<(TokenSet, UtcTimestamp), ErrorCode> {
        let http = HttpClient::new(&self.trust, NETWORK_TIMEOUT)?;
        let pkce = PkceSession::new()?;
        let callback = Callback::bind(sign_in.redirect_port.unwrap_or(0)).await?;
        let url = authorization_url_with(provider, &pkce, &callback.redirect_uri, sign_in.login_hint, sign_in.extra)?;
        browser.open_url(&url)?;
        let code = callback.wait_for_code(&pkce.state, LOGIN_TIMEOUT, attempt).await?;
        let now = self.clock.now_utc();
        let tokens = exchange_code(&http, provider, &code, &pkce.verifier, &callback.redirect_uri, account).await?;
        Ok((tokens, now))
    }

    /// Saves the grant (and the client secret) to the vault and attaches the new account. The
    /// caller holds `account_changes`.
    async fn enroll(
        &self,
        record: AccountRecord,
        server: StoredServer,
        tokens: &TokenSet,
        now: UtcTimestamp,
        client_secret: Option<&SecretString>,
    ) -> Result<AccountRecord, ErrorCode> {
        let refresh = refresh_token(tokens)?;
        let grant = Grant {
            access: &tokens.access_token,
            refresh,
            expires_at: token_expiry(now, tokens.expires_in_secs),
            client_secret: client_secret.map(|secret| secret.as_str()),
        };
        let vault = self.token_vault();
        if let Err(error) = save_grant(&vault, record.id, &grant) {
            let _ = vault.forget(record.id);
            return Err(error);
        }
        self.attach_new(record, server).await
    }

    /// Gives an existing account a new grant and server entry and attaches it again under its
    /// own id (its mail, drafts and outbox stay). On failure the previous grant and server entry
    /// are put back. A password the account signed in with before is dropped once the OAuth
    /// grant works. The caller holds `account_changes`.
    async fn reenroll(
        &self,
        record: AccountRecord,
        server: StoredServer,
        tokens: &TokenSet,
        now: UtcTimestamp,
        client_secret: Option<&SecretString>,
    ) -> Result<AccountRecord, ErrorCode> {
        let refresh = refresh_token(tokens)?;
        let grant = Grant {
            access: &tokens.access_token,
            refresh,
            expires_at: token_expiry(now, tokens.expires_in_secs),
            client_secret: client_secret.map(|secret| secret.as_str()),
        };
        let account = record.id;
        let vault = self.token_vault();
        let path = self.servers_path();
        let previous_server = servers::load(&path)?.remove(&account);
        let previous_grant = {
            let _change = self.oauth_vault_changes.lock().map_err(|_| vault_error())?;
            let previous = vault.load_oauth_session(account)?;
            save_grant(&vault, account, &grant)?;
            previous
        };
        let attached = async {
            let backend = self.backend(&record, &server)?;
            servers::update(&path, |all| {
                all.insert(account, server);
            })?;
            self.engine.attach_account(record, backend).await
        }
        .await;
        match attached {
            Ok(record) => {
                // Best effort: the OAuth grant is what the account uses from now on.
                let _ = self.secrets.delete(&SecretKey { account, kind: SecretKind::Password });
                Ok(record)
            }
            Err(error) => {
                // Best effort: the original error is what the user needs to see.
                if let Ok(_change) = self.oauth_vault_changes.lock() {
                    let _ = match &previous_grant {
                        Some(bytes) => vault.save_oauth_session(account, bytes),
                        // Only the new grant goes: a password the account had stays.
                        None => [SecretKind::OAuthSession, SecretKind::OAuthSessionKey]
                            .into_iter()
                            .try_for_each(|kind| self.secrets.delete(&SecretKey { account, kind })),
                    };
                }
                let _ = servers::update(&path, |all| match previous_server {
                    Some(previous) => {
                        all.insert(account, previous);
                    }
                    None => {
                        all.remove(&account);
                    }
                });
                Err(error)
            }
        }
    }

    pub(super) fn token_vault(&self) -> TokenVault {
        TokenVault::new(Arc::clone(&self.secrets), &self.data_dir)
    }

    pub(super) fn forget_account_secrets(&self, account: AccountId) -> Result<(), ErrorCode> {
        let _change = self.oauth_vault_changes.lock().map_err(|_| vault_error())?;
        self.token_vault().forget(account)
    }

    pub(super) fn oauth_credentials(
        &self,
        account: AccountId,
        user: String,
        config: &OAuthConfig,
    ) -> Result<Credentials, ErrorCode> {
        config.validate()?;
        let vault = self.token_vault();
        let missing = ErrorCode::AuthRequired { account };
        let bytes = vault.load_oauth_session(account)?.ok_or_else(|| missing.clone())?;
        let grant: StoredGrant = serde_json::from_slice(&bytes).map_err(|_| missing.clone())?;
        if grant.access.is_empty() || grant.refresh.is_empty() {
            return Err(missing);
        }
        let StoredGrant { access, refresh, expires_at, client_secret } = grant;
        let provider = config.provider(client_secret.clone());
        let client_secret = client_secret.map(Zeroizing::new);
        let changes = Arc::clone(&self.oauth_vault_changes);
        let callback = Arc::new(move |access: &str, expires_at, refresh: &str| {
            let _change = changes.lock().map_err(|_| vault_error())?;
            if vault.load_oauth_session(account)?.is_none() {
                return Err(ErrorCode::AuthRequired { account });
            }
            let grant = Grant {
                access,
                refresh,
                expires_at,
                client_secret: client_secret.as_ref().map(|secret| secret.as_str()),
            };
            save_grant(&vault, account, &grant)
        });
        let http = HttpClient::new(&self.trust, NETWORK_TIMEOUT)?;
        let source =
            RefreshingTokens::new(http, provider, account, Arc::clone(&self.clock), Zeroizing::new(refresh), None)
                .with_persistence(Zeroizing::new(access), expires_at, callback);
        Ok(Credentials::OAuth { user, tokens: Arc::new(source) })
    }
}

fn vault_error() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::CredentialStore }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_and_commit_exclude_each_other() {
        let ui = OAuthAttempt::default();
        let task = ui.clone();
        assert!(ui.cancel());
        assert!(task.begin_commit().is_err());
        assert!(!ui.committing());

        let ui = OAuthAttempt::default();
        let task = ui.clone();
        assert!(task.begin_commit().is_ok());
        assert!(ui.committing());
        assert!(!ui.cancel());
        assert!(task.begin_commit().is_err());
    }

    #[tokio::test]
    async fn stale_redirect_cannot_cancel_a_new_attempt() -> Result<(), ErrorCode> {
        let callback = Callback::bind(0).await?;
        let address = callback.listener.local_addr()?;
        let browser = async {
            for query in ["error=access_denied&state=old", "code=accepted&state=current"] {
                let mut socket = tokio::net::TcpStream::connect(address).await?;
                let request = format!("GET /?{query} HTTP/1.1\r\nHost: localhost\r\n\r\n");
                socket.write_all(request.as_bytes()).await?;
                socket.read_to_end(&mut Vec::new()).await?;
            }
            Ok::<_, ErrorCode>(())
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let attempt = OAuthAttempt::with_redirect_handler(move || tx.send(()).unwrap());
        let (code, ()) =
            tokio::try_join!(callback.wait_for_code("current", Duration::from_secs(5), &attempt), browser)?;
        assert_eq!(rx.try_iter().count(), 1);
        assert_eq!(code.as_str(), "accepted");
        Ok(())
    }

    #[tokio::test]
    async fn denial_with_current_state_ends_the_attempt() -> Result<(), ErrorCode> {
        let callback = Callback::bind(0).await?;
        let mut socket = tokio::net::TcpStream::connect(callback.listener.local_addr()?).await?;
        socket.write_all(b"GET /?error=access_denied&state=current HTTP/1.1\r\nHost: localhost\r\n\r\n").await?;
        let (tx, rx) = std::sync::mpsc::channel();
        let attempt = OAuthAttempt::with_redirect_handler(move || tx.send(()).unwrap());
        assert_eq!(
            callback.wait_for_code("current", Duration::from_secs(5), &attempt).await,
            Err(ErrorCode::OAuthFailed { reason: OAuthFailure::AccessDenied })
        );
        assert_eq!(rx.try_iter().count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn callback_deadline_ends_the_attempt() -> Result<(), ErrorCode> {
        let callback = Callback::bind(0).await?;
        let attempt = OAuthAttempt::with_redirect_handler(|| panic!("no redirect on timeout"));
        assert_eq!(
            callback.wait_for_code("current", Duration::ZERO, &attempt).await,
            Err(ErrorCode::OAuthFailed { reason: OAuthFailure::TimedOut })
        );
        Ok(())
    }
}
