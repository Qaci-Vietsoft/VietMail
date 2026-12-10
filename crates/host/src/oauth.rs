//! Account sign-in and vault-backed OAuth grants, including the 1-click Google sign-in: the
//! desktop OAuth client comes from `google-oauth.json` (as downloaded from Google Cloud Console)
//! or the environment, and the Gmail address from the provider's OpenID identity.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use vietmail_core_types::{
    AccountId, AccountRecord, EmailAddress, ErrorCode, InputField, OAuthFailure, PlatformService, ProviderKind,
    UtcTimestamp,
};
use vietmail_net::auth::Credentials;
use vietmail_net::http::HttpClient;
use vietmail_net::oauth::{
    GOOGLE_AUTHORIZE_URL, GOOGLE_SCOPES, GOOGLE_TOKEN_URL, GOOGLE_USERINFO_URL, LoopbackRedirect, OAuthProvider,
    PkceSession, RefreshingTokens, TokenSet, authorization_url_with, exchange_code, signed_in_email, token_expiry,
};
use vietmail_platform_win::token_vault::TokenVault;
use vietmail_ports::{BrowserLauncher, SecretString};
use zeroize::Zeroizing;

use crate::servers::StoredServer;
use crate::{EndpointConfig, Host, NETWORK_TIMEOUT, OAuthConfig, ServerConfig, TlsMode};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// File in the data directory holding the Google desktop OAuth client.
pub const GOOGLE_OAUTH_FILE: &str = "google-oauth.json";
/// Environment variable naming the Google desktop client; overrides [`GOOGLE_OAUTH_FILE`].
pub const GOOGLE_CLIENT_ID_VAR: &str = "VIETMAIL_GOOGLE_CLIENT_ID";
/// Environment variable holding that client's installed-app secret (optional).
pub const GOOGLE_CLIENT_SECRET_VAR: &str = "VIETMAIL_GOOGLE_CLIENT_SECRET";
/// Largest client file read (Google's is under 1 KiB).
const MAX_CLIENT_FILE: u64 = 64 * 1024;

fn bad_client() -> ErrorCode {
    ErrorCode::InvalidInput { field: InputField::Server }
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
        url.scheme() == "https" && url.host().is_some() && url.username().is_empty() && url.password().is_none()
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
        if allow_bundled
            && let Some(client_id) = non_empty(option_env!("VIETMAIL_GOOGLE_CLIENT_ID").map(str::to_owned))
        {
            let secret = non_empty(option_env!("VIETMAIL_GOOGLE_CLIENT_SECRET").map(str::to_owned))
                .map(Zeroizing::new);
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
        let NewOAuthAccount { address, provider, server, oauth, client_secret } = new;
        server.validate(provider)?;
        oauth.validate()?;
        let record = AccountRecord::new(address, provider);
        let provider = oauth.provider(client_secret.as_ref().map(|secret| secret.as_str().to_owned()));
        let sign_in = SignIn { redirect_port: oauth.redirect_port, login_hint: Some(server.user()), extra: &[] };
        let (tokens, now) = self.browser_sign_in(&provider, &sign_in, record.id, browser).await?;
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

    /// "Đăng nhập bằng Google": signs in with the configured Google client and adds the Gmail
    /// account it names, on Gmail's own servers.
    ///
    /// # Errors
    /// `invalid_input { server }` when no Google client is set up; as
    /// [`Host::add_google_account_with`].
    pub async fn add_google_account(&self, browser: &dyn BrowserLauncher) -> Result<AccountRecord, ErrorCode> {
        let config = self.google_oauth_config()?.ok_or_else(bad_client)?;
        self.add_google_account_with(&config, &GmailServers::default(), browser).await
    }

    /// Signs in with Google (PKCE in the system browser, `prompt=select_account consent`), reads
    /// the Gmail address from the OpenID identity, and adds it as a Gmail account over `servers`
    /// with XOAUTH2. The grant and the client secret go to the vault; a failed attach keeps
    /// nothing.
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
        config.validate()?;
        let oauth = config.public();
        oauth.validate()?;
        let provider = config.provider();
        let account = AccountId::new();
        let sign_in = SignIn { redirect_port: None, login_hint: None, extra: &[("prompt", "select_account consent")] };
        let (tokens, now) = self.browser_sign_in(&provider, &sign_in, account, browser).await?;
        let http = HttpClient::new(&self.trust, NETWORK_TIMEOUT)?;
        let address = signed_in_email(&http, &tokens, &config.client_id, Some(&config.userinfo_uri)).await?;
        let server = ServerConfig::Imap {
            imap: servers.imap.clone(),
            smtp: servers.smtp.clone(),
            managesieve: None,
            user: address.addr.clone(),
        };
        server.validate(ProviderKind::Gmail)?;
        let mut record = AccountRecord::new(address, ProviderKind::Gmail);
        record.id = account;
        self.enroll(record, StoredServer { server, oauth: Some(oauth) }, &tokens, now, config.client_secret.as_ref())
            .await
    }

    /// Opens the provider's sign-in page and exchanges the redirect's code; also returns when
    /// the exchange was asked for (the start of the access token's lifetime).
    async fn browser_sign_in(
        &self,
        provider: &OAuthProvider,
        sign_in: &SignIn<'_>,
        account: AccountId,
        browser: &dyn BrowserLauncher,
    ) -> Result<(TokenSet, UtcTimestamp), ErrorCode> {
        let http = HttpClient::new(&self.trust, NETWORK_TIMEOUT)?;
        let pkce = PkceSession::new()?;
        let redirect = LoopbackRedirect::bind_port(sign_in.redirect_port.unwrap_or(0)).await?;
        let redirect_uri = redirect.redirect_uri().to_owned();
        let url = authorization_url_with(provider, &pkce, &redirect_uri, sign_in.login_hint, sign_in.extra)?;
        browser.open_url(&url)?;
        let code = redirect.wait_for_code(&pkce.state, LOGIN_TIMEOUT).await?;
        let now = self.clock.now_utc();
        let tokens = exchange_code(&http, provider, &code, &pkce.verifier, &redirect_uri, account).await?;
        Ok((tokens, now))
    }

    /// Saves the grant (and the client secret) to the vault and attaches the account.
    async fn enroll(
        &self,
        record: AccountRecord,
        server: StoredServer,
        tokens: &TokenSet,
        now: UtcTimestamp,
        client_secret: Option<&SecretString>,
    ) -> Result<AccountRecord, ErrorCode> {
        let refresh = tokens
            .refresh_token
            .as_ref()
            .filter(|token| !token.is_empty())
            .ok_or(ErrorCode::OAuthFailed { reason: OAuthFailure::InvalidResponse })?;
        let grant = Grant {
            access: &tokens.access_token,
            refresh,
            expires_at: token_expiry(now, tokens.expires_in_secs),
            client_secret: client_secret.map(|secret| secret.as_str()),
        };
        let _changes = self.account_changes.lock().await;
        let vault = self.token_vault();
        if let Err(error) = save_grant(&vault, record.id, &grant) {
            let _ = vault.forget(record.id);
            return Err(error);
        }
        self.attach_new(record, server).await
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
