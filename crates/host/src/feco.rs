//! F-Eco launcher integration. A launch code is consumed once using the F-SDK PKCE protocol.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;
use vietmail_core_types::{AccountId, ErrorCode, UtcTimestamp};
use vietmail_net::auth::TokenSource;
use vietmail_net::http::{Auth, HttpClient, HttpResponse, is_loopback_http};
use vietmail_net::oauth::{OAuthProvider, PkceSession, RefreshingTokens, exchange_code, token_expiry};
use vietmail_net::tls::TrustAnchors;
use vietmail_ports::{Clock, SecretString, SystemClock};
use zeroize::Zeroizing;

const REDIRECT_URI: &str = "http://127.0.0.1:47280/callback";
const SCOPES: &str = "openid offline_access profile";
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_JSON: usize = 64 * 1024;

/// A launcher setup, or no setup when running standalone. The launch code is private.
pub struct FecoLaunchEnv {
    code: SecretString,
    client_id: String,
    issuer: Url,
    api: Url,
    redirect_uri: String,
    scopes: String,
    pub app_data_dir: Option<PathBuf>,
}

/// A structured launcher failure. Server response bodies can contain sensitive data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FecoError {
    Config { var: &'static str },
    ConsentRequired,
    InvalidCode,
    Network(ErrorCode),
    Rejected { status: u16 },
    InvalidResponse,
}

impl std::fmt::Display for FecoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config { var } => write!(f, "Missing or invalid {var}"),
            Self::ConsentRequired => f.write_str("F-Eco consent required"),
            Self::InvalidCode => f.write_str("F-Eco launch code rejected"),
            Self::Network(error) => write!(f, "F-Eco transport error: {error:?}"),
            Self::Rejected { status } => write!(f, "F-Eco HTTP status {status}"),
            Self::InvalidResponse => f.write_str("Invalid F-Eco response"),
        }
    }
}

impl std::error::Error for FecoError {}

fn endpoint(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https" || is_loopback_http(&url)))
    .then_some(url)
}

fn base_url(raw: &str) -> Option<Url> {
    let mut url = endpoint(raw)?;
    if url.query().is_some() {
        return None;
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Some(url)
}

impl FecoLaunchEnv {
    /// Reads launcher variables through a caller-supplied source.
    ///
    /// # Errors
    /// `Config` for missing or invalid active launch configuration.
    pub fn from_vars(read: impl Fn(&str) -> Option<OsString>) -> Result<Option<Self>, FecoError> {
        let get = |key: &'static str| -> Result<Option<String>, FecoError> {
            let value = read(key).map(|value| value.into_string().map_err(|_| FecoError::Config { var: key }));
            Ok(value.transpose()?.filter(|s| !s.trim().is_empty()))
        };
        let Some(code) = get("FECO_LAUNCH_CODE")? else { return Ok(None) };
        let need = |key| get(key)?.ok_or(FecoError::Config { var: key });
        let server = |key, alias| {
            let (value, var) = match get(key)? {
                Some(value) => (value, key),
                None => (get(alias)?.ok_or(FecoError::Config { var: key })?, alias),
            };
            base_url(&value).ok_or(FecoError::Config { var })
        };
        Ok(Some(Self {
            code: Zeroizing::new(code),
            client_id: need("FECO_CLIENT_ID")?,
            issuer: server("FECO_ISSUER_URL", "FECO_ISSUER")?,
            api: server("FECO_SERVER_URL", "FECO_API_URL")?,
            redirect_uri: get("FSDK_REDIRECT_URI")?.unwrap_or_else(|| REDIRECT_URI.to_owned()),
            scopes: get("FSDK_SCOPES")?.unwrap_or_else(|| SCOPES.to_owned()),
            app_data_dir: read("FECO_APP_DATA_DIR").filter(|value| !value.is_empty()).map(PathBuf::from),
        }))
    }
}

/// Fields returned by /v1/me, as allowed by the user's scopes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FecoIdentity {
    pub sub: String,
    pub name: Option<String>,
    pub picture: Option<String>,
    pub email: Option<String>,
    pub email_verified: Option<bool>,
    pub locale: Option<String>,
    pub zoneinfo: Option<String>,
    pub phone_number: Option<String>,
}

/// The authenticated launcher identity and in-memory session credentials.
pub struct FecoSession {
    pub identity: FecoIdentity,
    tokens: SessionTokens,
    clock: Arc<dyn Clock>,
}

enum SessionTokens {
    Refreshable(Box<RefreshingTokens>),
    AccessOnly { access: SecretString, expires_at: UtcTimestamp },
}

impl FecoSession {
    /// Supplies a current bearer token, refreshing the session if the server issued a grant.
    ///
    /// # Errors
    /// When the session expires, the grant is rejected, or transport fails.
    pub async fn access_token(&self) -> Result<SecretString, FecoError> {
        match &self.tokens {
            SessionTokens::Refreshable(tokens) => tokens.access_token().await.map_err(FecoError::Network),
            SessionTokens::AccessOnly { access, expires_at } if self.clock.now_utc() < *expires_at => {
                Ok(access.clone())
            }
            SessionTokens::AccessOnly { .. } => Err(FecoError::Rejected { status: 401 }),
        }
    }
}

#[derive(Deserialize)]
struct Discovery {
    token_endpoint: String,
}

#[derive(Deserialize)]
struct LaunchReply {
    authorization_code: String,
}

#[derive(Deserialize)]
struct ApiError {
    error: String,
}

fn decode<T: serde::de::DeserializeOwned>(response: &HttpResponse, launch: bool) -> Result<T, FecoError> {
    if !(200..300).contains(&response.status) {
        let name = serde_json::from_slice::<ApiError>(&response.body).ok().map(|e| e.error);
        return Err(match (name.as_deref(), response.status, launch) {
            (Some("consent_required"), _, _) => FecoError::ConsentRequired,
            (Some("invalid_grant"), _, true) => FecoError::InvalidCode,
            (_, status, _) => FecoError::Rejected { status },
        });
    }
    serde_json::from_slice(&response.body).map_err(|_| FecoError::InvalidResponse)
}

/// Reads the process's launcher input and returns `None` for a standalone launch.
///
/// # Errors
/// Configuration, exchange, or identity errors as described by [`FecoError`].
pub async fn session_from_launcher(trust: &TrustAnchors) -> Result<Option<FecoSession>, FecoError> {
    session_from_vars(|key| std::env::var_os(key), trust).await
}

/// Like [`session_from_launcher`], with the launcher variables read through `read`.
///
/// # Errors
/// Configuration, exchange, or identity errors as described by [`FecoError`].
pub async fn session_from_vars(
    read: impl Fn(&str) -> Option<OsString>,
    trust: &TrustAnchors,
) -> Result<Option<FecoSession>, FecoError> {
    match FecoLaunchEnv::from_vars(read)? {
        Some(config) => exchange_launch_code(config, trust).await.map(Some),
        None => Ok(None),
    }
}

/// Where the launcher sign-in stands, as an owned snapshot a UI can keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FecoSessionStatus {
    /// The host opened without the sign-in and `Host::connect_feco` has not finished yet.
    Pending,
    /// No launch code: VietMail runs standalone.
    Standalone,
    SignedIn(FecoIdentity),
    /// Launched by V-Launcher but the sign-in failed: VietMail runs standalone.
    Failed(FecoError),
}

impl FecoSessionStatus {
    /// The snapshot of a settled sign-in.
    #[must_use]
    pub fn of(result: &Result<Option<FecoSession>, FecoError>) -> Self {
        match result {
            Ok(Some(session)) => Self::SignedIn(session.identity.clone()),
            Ok(None) => Self::Standalone,
            Err(e) => Self::Failed(e.clone()),
        }
    }
}

/// Finds the OAuth token endpoint, trades the launch code for an authorization code,
/// exchanges it with the PKCE verifier, and fetches the bearer-authenticated identity.
///
/// # Errors
/// Configuration, exchange, or identity errors as described by [`FecoError`].
pub async fn exchange_launch_code(config: FecoLaunchEnv, trust: &TrustAnchors) -> Result<FecoSession, FecoError> {
    let local = is_loopback_http(&config.issuer) || is_loopback_http(&config.api);
    let http = if local { HttpClient::with_loopback_http(trust, TIMEOUT) } else { HttpClient::new(trust, TIMEOUT) }
        .map_err(FecoError::Network)?;
    let join = |url: &Url, path| url.join(path).map_err(|_| FecoError::InvalidResponse);
    let discovery_url = join(&config.issuer, ".well-known/openid-configuration")?;
    let discovery: Discovery =
        decode(&http.get(discovery_url.as_str(), &Auth::None, MAX_JSON).await.map_err(FecoError::Network)?, false)?;
    let token_endpoint = endpoint(&discovery.token_endpoint)
        .filter(|url| url.scheme() == "https" || local)
        .ok_or(FecoError::InvalidResponse)?;
    let pkce = PkceSession::new().map_err(FecoError::Network)?;
    let launch_url = join(&config.api, "v1/launch-codes/exchange")?;
    let request = serde_json::to_vec(&json!({
        "code": config.code.as_str(),
        "client_id": config.client_id,
        "redirect_uri": config.redirect_uri,
        "code_challenge": pkce.challenge,
        "scope": config.scopes,
    }))
    .map_err(|_| FecoError::InvalidResponse)?;
    let reply: LaunchReply = decode(
        &http.post(launch_url.as_str(), &Auth::None, "application/json", request).await.map_err(FecoError::Network)?,
        true,
    )?;
    let authorization_code = Zeroizing::new(reply.authorization_code);
    if authorization_code.is_empty() {
        return Err(FecoError::InvalidResponse);
    }
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let provider = OAuthProvider {
        authorize_url: String::new(),
        token_url: token_endpoint.into(),
        client_id: config.client_id,
        client_secret: None,
        scopes: Vec::new(),
    };
    let account = AccountId::new();
    let now = clock.now_utc();
    let token_set = exchange_code(&http, &provider, &authorization_code, &pkce.verifier, &config.redirect_uri, account)
        .await
        .map_err(|e| match e {
            ErrorCode::AuthRequired { .. } => FecoError::InvalidCode,
            ErrorCode::OAuthFailed { .. } => FecoError::InvalidResponse,
            other => FecoError::Network(other),
        })?;
    let me_url = join(&config.api, "v1/me")?;
    let identity: FecoIdentity = decode(
        &http
            .get(me_url.as_str(), &Auth::Bearer(&token_set.access_token), MAX_JSON)
            .await
            .map_err(FecoError::Network)?,
        false,
    )?;
    if identity.sub.trim().is_empty() {
        return Err(FecoError::InvalidResponse);
    }
    let tokens = if let Some(refresh) = token_set.refresh_token.clone().filter(|t| !t.is_empty()) {
        let refreshing = RefreshingTokens::new(http, provider, account, Arc::clone(&clock), refresh, None);
        refreshing.seed(&token_set).await;
        SessionTokens::Refreshable(Box::new(refreshing))
    } else {
        SessionTokens::AccessOnly {
            access: token_set.access_token,
            expires_at: token_expiry(now, token_set.expires_in_secs),
        }
    };
    Ok(FecoSession { identity, tokens, clock })
}
