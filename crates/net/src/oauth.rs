//! OAuth 2.0 authorization code flow with PKCE (RFC 7636) for native apps (RFC 8252): the
//! system browser signs the user in and redirects to a one-shot loopback listener on
//! `127.0.0.1`. The app never sees the account password.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use vietmail_core_types::{AccountId, ErrorCode, OAuthFailure, PlatformService, Protocol, UtcTimestamp};
use vietmail_ports::Clock;
use zeroize::Zeroizing;

use crate::auth::TokenSource;
use crate::http::HttpClient;

const INVALID: ErrorCode = ErrorCode::OAuthFailed { reason: OAuthFailure::InvalidResponse };
/// Largest redirect request read from the browser.
const MAX_REQUEST: usize = 16 * 1024;
/// Refresh this long before the access token expires.
const EXPIRY_MARGIN_MS: i64 = 60_000;

/// An authorization server.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthProvider {
    pub authorize_url: String,
    pub token_url: String,
    pub client_id: String,
    /// Google issues a (non-confidential) secret to desktop clients; Microsoft does not.
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
}

impl std::fmt::Debug for OAuthProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthProvider")
            .field("authorize_url", &self.authorize_url)
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

impl OAuthProvider {
    /// Gmail over IMAP/SMTP (`https://mail.google.com/`).
    #[must_use]
    pub fn google(client_id: &str, client_secret: Option<&str>) -> Self {
        Self {
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            client_id: client_id.into(),
            client_secret: client_secret.map(Into::into),
            scopes: vec!["https://mail.google.com/".into()],
        }
    }

    /// Outlook / Microsoft 365 over IMAP/SMTP.
    #[must_use]
    pub fn microsoft(client_id: &str) -> Self {
        Self {
            authorize_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
            token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
            client_id: client_id.into(),
            client_secret: None,
            scopes: vec![
                "https://outlook.office.com/IMAP.AccessAsUser.All".into(),
                "https://outlook.office.com/SMTP.Send".into(),
                "offline_access".into(),
            ],
        }
    }
}

fn random_b64(len: usize) -> Result<Zeroizing<String>, ErrorCode> {
    let mut buf = Zeroizing::new(vec![0_u8; len]);
    getrandom::fill(&mut buf).map_err(|_| ErrorCode::PlatformFailure { service: PlatformService::RandomNumbers })?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(buf.as_slice())))
}

/// One sign-in attempt's secrets.
pub struct PkceSession {
    /// 43 URL-safe characters (32 random bytes).
    pub verifier: Zeroizing<String>,
    /// `BASE64URL(SHA256(verifier))`.
    pub challenge: String,
    pub state: Zeroizing<String>,
}

impl std::fmt::Debug for PkceSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PkceSession").field("challenge", &self.challenge).finish_non_exhaustive()
    }
}

impl PkceSession {
    /// # Errors
    /// `platform_failure { random_numbers }`.
    pub fn new() -> Result<Self, ErrorCode> {
        let verifier = random_b64(32)?;
        Ok(Self { challenge: challenge_for(&verifier), verifier, state: random_b64(16)? })
    }
}

/// The S256 code challenge of a verifier.
#[must_use]
pub fn challenge_for(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The URL to open in the system browser.
///
/// # Errors
/// `oauth_failed { invalid_response }` for an unusable provider URL.
pub fn authorization_url(
    provider: &OAuthProvider,
    session: &PkceSession,
    redirect_uri: &str,
    login_hint: Option<&str>,
) -> Result<String, ErrorCode> {
    let scope = provider.scopes.join(" ");
    let mut params = vec![
        ("response_type", "code"),
        ("client_id", provider.client_id.as_str()),
        ("redirect_uri", redirect_uri),
        ("scope", scope.as_str()),
        ("state", session.state.as_str()),
        ("code_challenge", session.challenge.as_str()),
        ("code_challenge_method", "S256"),
        // Google: always return a refresh token.
        ("access_type", "offline"),
    ];
    if let Some(hint) = login_hint {
        params.push(("login_hint", hint));
    }
    let url = url::Url::parse_with_params(&provider.authorize_url, &params).map_err(|_| INVALID)?;
    if url.scheme() != "https" {
        return Err(INVALID);
    }
    Ok(url.into())
}

/// Reads the authorization code from the redirect's request target (`/?code=…&state=…`).
///
/// # Errors
/// `oauth_failed { state_mismatch }` when `state` differs (checked before anything else),
/// `{ access_denied }` when the user refused, `{ invalid_response }` otherwise.
pub fn parse_redirect(target: &str, expected_state: &str) -> Result<Zeroizing<String>, ErrorCode> {
    let query = target.split_once('?').map_or("", |(_, q)| q);
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "code" => code = Some(Zeroizing::new(v.into_owned())),
            "state" => state = Some(Zeroizing::new(v.into_owned())),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }
    let matches = state.as_deref().is_some_and(|s| constant_time_eq(s.as_bytes(), expected_state.as_bytes()));
    if !matches {
        return Err(ErrorCode::OAuthFailed { reason: OAuthFailure::StateMismatch });
    }
    match (code, error.as_deref()) {
        (_, Some("access_denied")) => Err(ErrorCode::OAuthFailed { reason: OAuthFailure::AccessDenied }),
        (Some(c), None) if !c.is_empty() => Ok(c),
        _ => Err(INVALID),
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The one-shot loopback redirect listener.
#[derive(Debug)]
pub struct LoopbackRedirect {
    listener: TcpListener,
    redirect_uri: String,
}

impl LoopbackRedirect {
    /// Listens on `127.0.0.1` at an ephemeral port (RFC 8252 §7.3).
    ///
    /// # Errors
    /// `network_unavailable`.
    pub async fn bind() -> Result<Self, ErrorCode> {
        Self::bind_port(0).await
    }

    /// Binds a registered loopback port, or an ephemeral one when `port` is zero.
    ///
    /// # Errors
    /// `network_unavailable` when the listener cannot bind.
    pub async fn bind_port(port: u16) -> Result<Self, ErrorCode> {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|_| ErrorCode::NetworkUnavailable)?;
        let port = listener.local_addr().map_err(|_| ErrorCode::NetworkUnavailable)?.port();
        Ok(Self { listener, redirect_uri: format!("http://127.0.0.1:{port}/") })
    }

    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the browser's redirect and returns the authorization code. Requests for other
    /// paths (`/favicon.ico`) are answered 404 and ignored.
    ///
    /// # Errors
    /// `oauth_failed { timed_out }` after `timeout`, and the errors of [`parse_redirect`].
    pub async fn wait_for_code(self, expected_state: &str, timeout: Duration) -> Result<Zeroizing<String>, ErrorCode> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let accept = tokio::time::timeout_at(deadline, self.listener.accept()).await;
            let Ok(Ok((mut sock, _))) = accept else {
                return Err(ErrorCode::OAuthFailed { reason: OAuthFailure::TimedOut });
            };
            let Ok(Some(target)) = tokio::time::timeout_at(deadline, read_request_target(&mut sock)).await else {
                continue;
            };
            let path = target.split('?').next().unwrap_or_default();
            if path != "/" {
                let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                continue;
            }
            let result = parse_redirect(&target, expected_state);
            let body: &[u8] = if result.is_ok() { DONE_PAGE.as_bytes() } else { FAILED_PAGE.as_bytes() };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(body).await;
            let _ = sock.shutdown().await;
            return result;
        }
    }
}

const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>VietMail</title><p>Đăng nhập hoàn tất. Bạn có thể đóng thẻ này. / Sign-in complete. You can close this tab.</p>";
const FAILED_PAGE: &str = "<!doctype html><meta charset=utf-8><title>VietMail</title><p>Đăng nhập không thành công. / Sign-in failed.</p>";

/// The request target of an HTTP/1.x `GET`, or `None` for anything else.
async fn read_request_target(sock: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 || buf.len() + n > MAX_REQUEST {
            return None;
        }
        buf.extend_from_slice(chunk.get(..n)?);
    }
    let line = buf.split(|&b| b == b'\r').next()?;
    let line = std::str::from_utf8(line).ok()?;
    let mut parts = line.split(' ');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("GET"), Some(target), Some(v)) if v.starts_with("HTTP/1.") => Some(target.to_owned()),
        _ => None,
    }
}

/// Tokens from the token endpoint. Both are wiped when dropped.
pub struct TokenSet {
    pub access_token: Zeroizing<String>,
    pub refresh_token: Option<Zeroizing<String>>,
    pub expires_in_secs: Option<u64>,
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet").field("expires_in_secs", &self.expires_in_secs).finish_non_exhaustive()
    }
}

/// Interprets a token endpoint reply.
///
/// # Errors
/// `auth_required { account }` for `invalid_grant` (revoked or expired refresh token),
/// `server_temporarily_unavailable { oauth }` for 5xx, `oauth_failed { invalid_response }`
/// otherwise.
pub fn parse_token_response(status: u16, body: &[u8], account: AccountId) -> Result<TokenSet, ErrorCode> {
    let json: serde_json::Value = serde_json::from_slice(body).map_err(|_| {
        if status >= 500 { ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::OAuth } } else { INVALID }
    })?;
    if !(200..300).contains(&status) {
        return Err(match json.get("error").and_then(|e| e.as_str()) {
            Some("invalid_grant") => ErrorCode::AuthRequired { account },
            Some("access_denied") => ErrorCode::OAuthFailed { reason: OAuthFailure::AccessDenied },
            _ if status >= 500 => ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::OAuth },
            _ => INVALID,
        });
    }
    let token_type_ok = json.get("token_type").and_then(|t| t.as_str()).is_none_or(|t| t.eq_ignore_ascii_case("bearer"));
    let access = json.get("access_token").and_then(|t| t.as_str()).filter(|t| !t.is_empty());
    match (access, token_type_ok) {
        (Some(a), true) => Ok(TokenSet {
            access_token: Zeroizing::new(a.to_owned()),
            refresh_token: json.get("refresh_token").and_then(|t| t.as_str()).map(|t| Zeroizing::new(t.to_owned())),
            expires_in_secs: json.get("expires_in").and_then(serde_json::Value::as_u64),
        }),
        _ => Err(INVALID),
    }
}

/// Exchanges the authorization code (with the PKCE verifier) for tokens.
///
/// # Errors
/// See [`parse_token_response`]; transport errors.
pub async fn exchange_code(
    http: &HttpClient,
    provider: &OAuthProvider,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    account: AccountId,
) -> Result<TokenSet, ErrorCode> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", provider.client_id.as_str()),
    ];
    if let Some(s) = &provider.client_secret {
        form.push(("client_secret", s));
    }
    let resp = http.post_form(&provider.token_url, &form).await?;
    parse_token_response(resp.status, &resp.body, account)
}

/// Called with a rotated refresh token so it can be persisted (secret store).
pub type RotationHook = Arc<dyn Fn(&str) -> Result<(), ErrorCode> + Send + Sync>;

/// Persists the new access token, its expiry, and the current refresh token together.
pub type TokenUpdateHook = Arc<dyn Fn(&str, UtcTimestamp, &str) -> Result<(), ErrorCode> + Send + Sync>;

/// Expiry of an OAuth token reply, relative to when it was requested.
#[must_use]
pub fn token_expiry(now: UtcTimestamp, expires_in_secs: Option<u64>) -> UtcTimestamp {
    let ttl = i64::try_from(expires_in_secs.unwrap_or(3600)).unwrap_or(i64::MAX);
    now.saturating_add_millis(ttl.saturating_mul(1000))
}

struct TokenState {
    refresh: Zeroizing<String>,
    access: Option<(Zeroizing<String>, UtcTimestamp)>,
    revoked: bool,
    needs_persistence: bool,
}

/// Keeps an access token fresh using the refresh token, transparently. Once the provider
/// reports the grant revoked it stops calling the provider and reports `auth_required`.
pub struct RefreshingTokens {
    http: HttpClient,
    provider: OAuthProvider,
    account: AccountId,
    clock: Arc<dyn Clock>,
    on_rotate: Option<RotationHook>,
    on_update: Option<TokenUpdateHook>,
    state: Mutex<TokenState>,
}

impl RefreshingTokens {
    #[must_use]
    pub fn new(
        http: HttpClient,
        provider: OAuthProvider,
        account: AccountId,
        clock: Arc<dyn Clock>,
        refresh_token: Zeroizing<String>,
        on_rotate: Option<RotationHook>,
    ) -> Self {
        Self {
            http,
            provider,
            account,
            clock,
            on_rotate,
            on_update: None,
            state: Mutex::new(TokenState { refresh: refresh_token, access: None, revoked: false, needs_persistence: false }),
        }
    }

    /// Supplies the cached access token and a hook for saving each refreshed grant.
    #[must_use]
    pub fn with_persistence(
        mut self,
        access: Zeroizing<String>,
        expires_at: UtcTimestamp,
        on_update: TokenUpdateHook,
    ) -> Self {
        self.state.get_mut().access = Some((access, expires_at));
        self.on_update = Some(on_update);
        self
    }

    /// Seeds the current access token (right after the sign-in exchange).
    pub async fn seed(&self, tokens: &TokenSet) {
        let mut st = self.state.lock().await;
        let exp = token_expiry(self.clock.now_utc(), tokens.expires_in_secs);
        st.access = Some((tokens.access_token.clone(), exp));
    }
}

#[async_trait]
impl TokenSource for RefreshingTokens {
    async fn access_token(&self) -> Result<Zeroizing<String>, ErrorCode> {
        let mut st = self.state.lock().await;
        if st.revoked {
            return Err(ErrorCode::AuthRequired { account: self.account });
        }
        if st.needs_persistence
            && let (Some(hook), Some((access, expires_at))) = (&self.on_update, &st.access)
        {
            hook(access, *expires_at, &st.refresh)?;
            st.needs_persistence = false;
        }
        let now = self.clock.now_utc();
        if let Some((tok, exp)) = &st.access
            && now.saturating_add_millis(EXPIRY_MARGIN_MS) < *exp
        {
            return Ok(tok.clone());
        }
        let refresh = st.refresh.clone();
        let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", refresh.as_str()), ("client_id", self.provider.client_id.as_str())];
        if let Some(s) = &self.provider.client_secret {
            form.push(("client_secret", s));
        }
        let resp = self.http.post_form(&self.provider.token_url, &form).await?;
        let tokens = match parse_token_response(resp.status, &resp.body, self.account) {
            Ok(t) => t,
            Err(e @ ErrorCode::AuthRequired { .. }) => {
                st.revoked = true;
                st.access = None;
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        let exp = token_expiry(now, tokens.expires_in_secs);
        if let Some(new_refresh) = tokens.refresh_token.filter(|token| !token.is_empty())
            && new_refresh.as_str() != st.refresh.as_str()
        {
            if let Some(hook) = &self.on_rotate {
                hook(&new_refresh)?;
            }
            st.refresh = new_refresh;
        }
        st.access = Some((tokens.access_token.clone(), exp));
        if let Some(hook) = &self.on_update {
            // Keep a rotated token in RAM if the vault is temporarily unavailable. Retrying
            // persistence must not send the already-consumed refresh token a second time.
            st.needs_persistence = true;
            hook(&tokens.access_token, exp, &st.refresh)?;
            st.needs_persistence = false;
        }
        Ok(tokens.access_token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 7636 Appendix B test vector.
    #[test]
    fn s256_challenge_matches_the_rfc_vector() {
        assert_eq!(challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    /// multi-account › Đăng nhập Gmail bằng OAuth 2.0 + PKCE (verifier, S256 challenge, state).
    #[test]
    fn sign_in_url_carries_pkce_and_state_over_loopback() {
        let s = PkceSession::new().unwrap();
        assert_eq!(s.verifier.len(), 43);
        assert_eq!(s.challenge, challenge_for(&s.verifier));
        let other = PkceSession::new().unwrap();
        assert_ne!(s.state.as_str(), other.state.as_str());
        let url = authorization_url(&OAuthProvider::google("cid", Some("sec")), &s, "http://127.0.0.1:5555/", Some("a@gmail.com")).unwrap();
        let parsed = url::Url::parse(&url).unwrap();
        let q: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["code_challenge"], s.challenge);
        assert_eq!(q["state"], s.state.as_str());
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:5555/");
        assert!(!url.contains(s.verifier.as_str()), "the verifier never leaves the app");
        assert!(!url.contains("sec"), "the client secret is only sent to the token endpoint");
    }

    /// multi-account › Đăng nhập Gmail bằng OAuth 2.0 + PKCE (`state` verified).
    #[test]
    fn redirect_state_is_verified_before_the_code_is_used() {
        assert_eq!(parse_redirect("/?code=abc&state=xyz", "xyz").unwrap().as_str(), "abc");
        assert_eq!(parse_redirect("/?code=abc&state=evil", "xyz"), Err(ErrorCode::OAuthFailed { reason: OAuthFailure::StateMismatch }));
        assert_eq!(parse_redirect("/?code=abc", "xyz"), Err(ErrorCode::OAuthFailed { reason: OAuthFailure::StateMismatch }));
        assert_eq!(
            parse_redirect("/?error=access_denied&state=xyz", "xyz"),
            Err(ErrorCode::OAuthFailed { reason: OAuthFailure::AccessDenied })
        );
    }

    #[test]
    fn token_responses_are_classified() {
        let acc = AccountId::new();
        let ok = parse_token_response(200, br#"{"access_token":"ya29","refresh_token":"1//r","expires_in":3599,"token_type":"Bearer"}"#, acc).unwrap();
        assert_eq!((ok.access_token.as_str(), ok.refresh_token.as_deref().map(String::as_str), ok.expires_in_secs), ("ya29", Some("1//r"), Some(3599)));
        assert_eq!(parse_token_response(400, br#"{"error":"invalid_grant"}"#, acc).unwrap_err(), ErrorCode::AuthRequired { account: acc });
        assert_eq!(
            parse_token_response(503, b"<html>", acc).unwrap_err(),
            ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::OAuth }
        );
        assert_eq!(parse_token_response(200, br#"{"access_token":"x","token_type":"mac"}"#, acc).unwrap_err(), INVALID);
        assert!(!format!("{ok:?}").contains("ya29"));
    }

    #[tokio::test]
    async fn loopback_listener_returns_the_code_and_ignores_other_paths() {
        let lb = LoopbackRedirect::bind().await.unwrap();
        let uri = lb.redirect_uri().to_owned();
        assert!(uri.starts_with("http://127.0.0.1:"));
        let addr = uri.trim_start_matches("http://").trim_end_matches('/').to_owned();
        let browser = tokio::spawn(async move {
            for target in ["/favicon.ico", "/?code=the-code&state=s1"] {
                let mut c = tokio::net::TcpStream::connect(&addr).await.unwrap();
                c.write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
                let mut out = Vec::new();
                c.read_to_end(&mut out).await.unwrap();
            }
        });
        let code = lb.wait_for_code("s1", Duration::from_secs(10)).await.unwrap();
        assert_eq!(code.as_str(), "the-code");
        browser.await.unwrap();
    }

    #[tokio::test]
    async fn loopback_listener_times_out() {
        let lb = LoopbackRedirect::bind().await.unwrap();
        assert_eq!(
            lb.wait_for_code("s", Duration::from_millis(50)).await,
            Err(ErrorCode::OAuthFailed { reason: OAuthFailure::TimedOut })
        );
    }
}
