//! How a backend signs in. Secrets stay in [`zeroize`]-wiped buffers and never reach a log:
//! `Debug` is redacted.

use std::sync::Arc;

use async_trait::async_trait;
use vietmail_core_types::ErrorCode;
use vietmail_ports::SecretString;
use zeroize::Zeroizing;

/// Supplies a valid OAuth access token, refreshing it when needed (see [`crate::oauth`]).
#[async_trait]
pub trait TokenSource: Send + Sync {
    /// A currently valid access token.
    ///
    /// # Errors
    /// `auth_required` when the refresh token was revoked: the user must sign in again.
    async fn access_token(&self) -> Result<Zeroizing<String>, ErrorCode>;
}

/// Sign-in material of one account.
#[derive(Clone)]
pub enum Credentials {
    /// Password (Stalwart Basic, generic IMAP/SMTP).
    Password { user: String, password: SecretString },
    /// OAuth 2.0 bearer tokens (Gmail, Outlook/M365 XOAUTH2; Stalwart Bearer).
    OAuth { user: String, tokens: Arc<dyn TokenSource> },
}

impl Credentials {
    #[must_use]
    pub fn user(&self) -> &str {
        match self {
            Self::Password { user, .. } | Self::OAuth { user, .. } => user,
        }
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Password { user, .. } => f.debug_struct("Password").field("user", user).finish_non_exhaustive(),
            Self::OAuth { user, .. } => f.debug_struct("OAuth").field("user", user).finish_non_exhaustive(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_secrets() {
        let c = Credentials::Password { user: "me@x.example".into(), password: Zeroizing::new("hunter2".into()) };
        let shown = format!("{c:?}");
        assert!(shown.contains("me@x.example") && !shown.contains("hunter2"));
    }
}
