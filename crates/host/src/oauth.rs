//! Account sign-in and vault-backed OAuth grants.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use vietmail_core_types::{
    AccountId, AccountRecord, EmailAddress, ErrorCode, OAuthFailure, PlatformService, ProviderKind, UtcTimestamp,
};
use vietmail_net::auth::Credentials;
use vietmail_net::http::HttpClient;
use vietmail_net::oauth::{
    LoopbackRedirect, PkceSession, RefreshingTokens, authorization_url, exchange_code, token_expiry,
};
use vietmail_platform_win::token_vault::TokenVault;
use vietmail_ports::{BrowserLauncher, SecretString};
use zeroize::Zeroizing;

use crate::servers::StoredServer;
use crate::{Host, NETWORK_TIMEOUT, OAuthConfig, ServerConfig};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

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
        let http = HttpClient::new(&self.trust, NETWORK_TIMEOUT)?;
        let pkce = PkceSession::new()?;
        let redirect = LoopbackRedirect::bind_port(oauth.redirect_port.unwrap_or(0)).await?;
        let redirect_uri = redirect.redirect_uri().to_owned();
        browser.open_url(&authorization_url(&provider, &pkce, &redirect_uri, Some(server.user()))?)?;
        let code = redirect.wait_for_code(&pkce.state, LOGIN_TIMEOUT).await?;
        let now = self.clock.now_utc();
        let tokens = exchange_code(&http, &provider, &code, &pkce.verifier, &redirect_uri, record.id).await?;
        let refresh = tokens
            .refresh_token
            .as_ref()
            .filter(|token| !token.is_empty())
            .ok_or(ErrorCode::OAuthFailed { reason: OAuthFailure::InvalidResponse })?;
        let grant = Grant {
            access: &tokens.access_token,
            refresh,
            expires_at: token_expiry(now, tokens.expires_in_secs),
            client_secret: client_secret.as_ref().map(|secret| secret.as_str()),
        };
        let _changes = self.account_changes.lock().await;
        let vault = self.token_vault();
        if let Err(error) = save_grant(&vault, record.id, &grant) {
            let _ = vault.forget(record.id);
            return Err(error);
        }
        self.attach_new(record, StoredServer { server, oauth: Some(oauth) }).await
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
