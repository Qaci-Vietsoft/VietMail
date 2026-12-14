//! OAuth for Gemini is separate from mail. Only the fixed Google token endpoint
//! sees a refresh token. A changed quota project requires a new consent.
use super::{HttpAiProvider, HttpClient, Prompt, unavailable};
use crate::oauth::{GOOGLE_TOKEN_URL, OAuthProvider};
use vietmail_core_types::{AiProviderConfig, AiProviderKind, ErrorCode, GeminiFailure, OAuthFailure};
use vietmail_ports::{AiConnection, SecretString};
use zeroize::Zeroizing;

fn verification_error(status: u16) -> ErrorCode {
    ErrorCode::GeminiRejected { status, reason: GeminiFailure::ApiRejected }
}

fn refresh_error(status: u16, body: &[u8]) -> ErrorCode {
    let data: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let reason = match data.get("error").and_then(serde_json::Value::as_str) {
        Some("invalid_grant") => GeminiFailure::InvalidGrant,
        Some("invalid_client") => GeminiFailure::InvalidClient,
        _ => GeminiFailure::RefreshRejected,
    };
    ErrorCode::GeminiRejected { status, reason }
}

pub(super) fn api_error(status: u16, body: &[u8]) -> ErrorCode {
    let data: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let reason = data
        .pointer("/error/details")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|detail| match detail.get("reason")?.as_str()? {
            "SERVICE_DISABLED" => Some(GeminiFailure::ServiceDisabled),
            "ACCESS_TOKEN_SCOPE_INSUFFICIENT" => Some(GeminiFailure::InsufficientScope),
            "CONSUMER_INVALID" => Some(GeminiFailure::ConsumerInvalid),
            "USER_PROJECT_DENIED" => Some(GeminiFailure::UserProjectDenied),
            "BILLING_DISABLED" => Some(GeminiFailure::BillingDisabled),
            _ => None,
        })
        .unwrap_or(GeminiFailure::ApiRejected);
    ErrorCode::GeminiRejected { status, reason }
}

#[derive(Debug, Clone)]
pub struct GeminiClient {
    provider: OAuthProvider,
    pub(super) project: String,
    http: HttpClient,
}

impl GeminiClient {
    #[must_use]
    pub fn new(http: HttpClient, id: &str, secret: &str, project: String) -> Option<Self> {
        if !id.ends_with(".apps.googleusercontent.com")
            || secret.trim().is_empty()
            || project.is_empty()
            || !project.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
        let mut provider = OAuthProvider::google(id, Some(secret));
        // Gemini Developer API OAuth scope pair: https://ai.google.dev/gemini-api/docs/oauth
        provider.scopes = vec![
            "https://www.googleapis.com/auth/cloud-platform".into(),
            "https://www.googleapis.com/auth/generative-language.retriever".into(),
        ];
        Some(Self { provider, project, http })
    }

    #[must_use]
    pub const fn provider(&self) -> &OAuthProvider {
        &self.provider
    }

    fn refresh<'a>(&self, grant: &'a str) -> Result<&'a str, ErrorCode> {
        let (project, token) = grant.split_once(':').ok_or_else(unavailable)?;
        if project != self.project || token.is_empty() {
            return Err(unavailable());
        }
        Ok(token)
    }

    pub(super) async fn access_token(&self, grant: &str) -> Result<Zeroizing<String>, ErrorCode> {
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", self.refresh(grant)?),
            ("client_id", self.provider.client_id.as_str()),
            ("client_secret", self.provider.client_secret.as_deref().ok_or_else(unavailable)?),
        ];
        let response = self.http.post_form(GOOGLE_TOKEN_URL, &form).await?;
        if matches!(response.status, 408 | 429 | 500..=599) {
            return Err(ErrorCode::ServerTemporarilyUnavailable { protocol: vietmail_core_types::Protocol::OAuth });
        }
        if response.status != 200 {
            return Err(refresh_error(response.status, &response.body));
        }
        let invalid = ErrorCode::OAuthFailed { reason: OAuthFailure::InvalidResponse };
        let mut json: serde_json::Value = serde_json::from_slice(&response.body).map_err(|_| invalid.clone())?;
        match json.get_mut("access_token").map(serde_json::Value::take) {
            Some(serde_json::Value::String(token)) if !token.is_empty() => Ok(Zeroizing::new(token)),
            _ => Err(invalid),
        }
    }
}

impl HttpAiProvider {
    #[must_use]
    pub const fn gemini_client(&self) -> Option<&GeminiClient> {
        self.gemini.as_ref()
    }

    /// Check both refresh and inference with a fixed prompt before replacing a working grant.
    ///
    /// # Errors
    /// Missing client, rejected credentials, model, billing or network failure.
    pub async fn verify_gemini(&self, config: &AiProviderConfig, refresh: &str) -> Result<SecretString, ErrorCode> {
        let client = self.gemini.as_ref().ok_or_else(unavailable)?;
        if config.kind != AiProviderKind::GeminiOAuth {
            return Err(unavailable());
        }
        let grant = SecretString::new(format!("{}:{refresh}", client.project));
        let connection = AiConnection { config: config.clone(), api_key: Some(grant.clone()) };
        let prompt = Prompt { system: "Connection check".into(), user: "Reply OK".into(), max_tokens: 128 };
        self.chat_with_status(&connection, &prompt, verification_error).await?;
        Ok(grant)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::tls::TrustAnchors;

    #[test]
    fn linking_preserves_the_status_while_normal_requests_stay_retryable() {
        for status in [408, 429, 500, 503, 504] {
            assert_eq!(
                verification_error(status),
                ErrorCode::GeminiRejected { status, reason: GeminiFailure::ApiRejected }
            );
            assert!(matches!(super::super::status_error(status), ErrorCode::ServerTemporarilyUnavailable { .. }));
        }
    }

    #[test]
    fn gemini_denials_keep_only_the_stage_status_and_known_reason() {
        assert_eq!(
            refresh_error(400, br#"{"error":"invalid_grant","error_description":"private"}"#),
            ErrorCode::GeminiRejected { status: 400, reason: GeminiFailure::InvalidGrant }
        );
        for (code, reason) in [
            ("SERVICE_DISABLED", GeminiFailure::ServiceDisabled),
            ("ACCESS_TOKEN_SCOPE_INSUFFICIENT", GeminiFailure::InsufficientScope),
            ("CONSUMER_INVALID", GeminiFailure::ConsumerInvalid),
            ("USER_PROJECT_DENIED", GeminiFailure::UserProjectDenied),
            ("BILLING_DISABLED", GeminiFailure::BillingDisabled),
            ("private", GeminiFailure::ApiRejected),
        ] {
            let body = serde_json::json!({"error":{"message":"private","details":[{},{"reason":code}]}});
            assert_eq!(api_error(403, body.to_string().as_bytes()), ErrorCode::GeminiRejected { status: 403, reason });
        }
        assert_eq!(
            api_error(401, b"private"),
            ErrorCode::GeminiRejected { status: 401, reason: GeminiFailure::ApiRejected }
        );
    }

    #[test]
    fn dedicated_client_never_requests_mail_or_reuses_another_project() {
        let http = HttpClient::new(&TrustAnchors::default(), super::super::AI_TIMEOUT).unwrap();
        let client =
            GeminiClient::new(http, "desktop.apps.googleusercontent.com", "private-value", "project-a".into()).unwrap();
        let session = crate::oauth::PkceSession::new().unwrap();
        let url = crate::oauth::authorization_url_with(
            client.provider(),
            &session,
            "http://127.0.0.1:12345/",
            None,
            &[("prompt", "select_account consent")],
        )
        .unwrap();
        let url = url::Url::parse(&url).unwrap();
        let scopes: Vec<_> = url.query_pairs().filter(|(key, _)| key == "scope").map(|(_, value)| value).collect();
        assert_eq!(
            scopes,
            [
                "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/generative-language.retriever"
            ]
        );
        assert!(!format!("{client:?}").contains("private-value"));
        assert!(client.refresh("project-b:grant").is_err());
        assert!(client.refresh("project-a:").is_err());
        assert_eq!(client.refresh("project-a:grant").unwrap(), "grant");
        assert_eq!(super::super::key_header(AiProviderKind::GeminiOAuth, "access").unwrap().0, "authorization");
    }
}
