//! The AI assistant port (ai-and-mcp › Pluggable AI Provider Architecture).
//!
//! The engine decides *what* may reach a model (sanitised plain text only, never decrypted mail
//! for a cloud provider, untrusted-data markers around it) and keeps the API key in the
//! [`crate::SecretStore`]; an adapter only speaks a provider's HTTP dialect. Every call carries
//! its [`AiConnection`], so one adapter serves every account and keeps no secret of its own.

use async_trait::async_trait;
use vietmail_core_types::{
    AiProviderConfig, AiRewrite, AiRewriteRequest, AiSmartReplies, AiSmartReplyRequest, AiSummary, AiSummaryRequest,
    AiTranslation, AiTranslationRequest, ErrorCode,
};

use crate::SecretString;

/// Where and as whom to call a provider for one request. The key is wiped from memory on drop
/// and never printed.
#[derive(Clone)]
pub struct AiConnection {
    pub config: AiProviderConfig,
    /// The provider credential (API key, Gemini refresh grant or optional local token).
    pub api_key: Option<SecretString>,
}

impl std::fmt::Debug for AiConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiConnection")
            .field("config", &self.config)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// A language model behind a provider's API.
///
/// Contract for implementations: refuse a connection whose configuration breaks the endpoint
/// policy (`vietmail_core_types::check_ai_endpoint`) before opening any socket; follow no
/// redirect; bound response size and time; never log the key or the content.
#[async_trait]
pub trait AiProvider: Send + Sync {
    /// Check adapter policy before reading any mail or opening the credential vault.
    fn supports(&self, _config: &AiProviderConfig) -> bool {
        true
    }

    /// # Errors
    /// Transport errors; `invalid_input { ai_api_key }` when the key is refused;
    /// `server_rejected` / `server_temporarily_unavailable { ai_provider }`;
    /// `protocol_violation { ai_provider }` for an unreadable answer.
    async fn summarize(&self, connection: &AiConnection, request: &AiSummaryRequest) -> Result<AiSummary, ErrorCode>;

    /// # Errors
    /// As [`AiProvider::summarize`].
    async fn translate(
        &self,
        connection: &AiConnection,
        request: &AiTranslationRequest,
    ) -> Result<AiTranslation, ErrorCode>;

    /// # Errors
    /// As [`AiProvider::summarize`].
    async fn rewrite(&self, connection: &AiConnection, request: &AiRewriteRequest) -> Result<AiRewrite, ErrorCode>;

    /// # Errors
    /// As [`AiProvider::summarize`].
    async fn smart_replies(
        &self,
        connection: &AiConnection,
        request: &AiSmartReplyRequest,
    ) -> Result<AiSmartReplies, ErrorCode>;
}

#[cfg(test)]
mod tests {
    use vietmail_core_types::AiProviderKind;

    use super::*;

    #[test]
    fn debug_output_never_shows_the_key() {
        let c = AiConnection {
            config: AiProviderConfig::new(AiProviderKind::OpenAi, "gpt-x"),
            api_key: Some(SecretString::new("sk-live-SECRET".into())),
        };
        let printed = format!("{c:?}");
        assert!(!printed.contains("SECRET") && printed.contains("[redacted]"), "{printed}");
    }
}
