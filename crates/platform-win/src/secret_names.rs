//! The name each kind of secret has in the OS vault (part of the stored entry: never rename one).

use vietmail_ports::SecretKind;

pub(crate) const fn kind_name(kind: SecretKind) -> &'static str {
    match kind {
        SecretKind::Password => "password",
        SecretKind::RefreshToken => "refresh-token",
        SecretKind::MasterKey => "master-key",
        SecretKind::OAuthSession => "oauth-session",
        SecretKind::OAuthSessionKey => "oauth-session-key",
        SecretKind::AiApiKey => "ai-api-key",
        SecretKind::GeminiGrant => "gemini-grant",
    }
}
