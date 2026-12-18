//! The engine's [`AiProvider`]: the HTTP providers, plus Claude Code signed in on this machine.
//!
//! Only Claude Code answers the mail actions: it runs with every tool off and the user's own
//! instruction files, hooks and MCP servers skipped (`--safe-mode`), so it can only read the
//! message it is given. Codex and Gemini CLI still load the user's instruction files and MCP
//! servers, and Codex can read files: they are refused here (`capability_missing`) and only
//! answer questions typed in the settings.
//!
//! The prompts and the reading of the answers are those of the HTTP providers
//! ([`vietmail_net::ai::prompts`]); the task's instructions travel in the message, because the
//! system prompt of a spare process is fixed before the task is known.

use std::sync::Arc;

use async_trait::async_trait;
use vietmail_core_types::{
    AiCliTool, AiProviderConfig, AiProviderKind, AiRewrite, AiRewriteRequest, AiSmartReplies, AiSmartReplyRequest,
    AiSummary, AiSummaryRequest, AiTranslation, AiTranslationRequest, ErrorCode, Protocol,
};
use vietmail_net::ai::{HttpAiProvider, Prompt, prompts};
use vietmail_ports::{AiConnection, AiProvider};

use super::{AiCli, AiTask};

/// Routes each account's provider to its transport.
#[derive(Debug)]
pub struct AiRouter {
    http: Arc<HttpAiProvider>,
    cli: Arc<AiCli>,
}

impl AiRouter {
    #[must_use]
    pub const fn new(http: Arc<HttpAiProvider>, cli: Arc<AiCli>) -> Self {
        Self { http, cli }
    }

    /// Whether `config` is a command-line tool that may answer mail actions.
    #[must_use]
    pub fn cli_for_mail(config: &AiProviderConfig) -> bool {
        config.kind == AiProviderKind::ClaudeCli
    }

    /// The tool's answer to `prompt`, the instructions first, then the data.
    async fn ask(&self, config: &AiProviderConfig, prompt: &Prompt, task: AiTask) -> Result<String, ErrorCode> {
        let tool = AiCliTool::Claude;
        let message = task_message(prompt);
        match self.cli.ask(tool, &config.model, &message, task).await {
            Ok(answer) => {
                let text = prompts::clean_answer(&answer.text);
                if text.is_empty() {
                    return Err(ErrorCode::ProtocolViolation { protocol: Protocol::AiProvider });
                }
                Ok(text)
            }
            Err(error) => Err(ErrorCode::AiToolFailed { tool, error }),
        }
    }
}

/// The one message a command-line tool gets for a task: its instructions, then the data.
#[must_use]
pub fn task_message(prompt: &Prompt) -> String {
    format!("{}\n\n{}", prompt.system, prompt.user)
}

#[async_trait]
impl AiProvider for AiRouter {
    fn supports(&self, config: &AiProviderConfig) -> bool {
        if config.kind.is_cli() { Self::cli_for_mail(config) } else { self.http.supports(config) }
    }

    async fn summarize(&self, connection: &AiConnection, request: &AiSummaryRequest) -> Result<AiSummary, ErrorCode> {
        if !Self::cli_for_mail(&connection.config) {
            return self.http.summarize(connection, request).await;
        }
        let text = self.ask(&connection.config, &prompts::summary(request)?, AiTask::Summarize).await?;
        Ok(prompts::read_summary(&text))
    }

    async fn translate(
        &self,
        connection: &AiConnection,
        request: &AiTranslationRequest,
    ) -> Result<AiTranslation, ErrorCode> {
        if !Self::cli_for_mail(&connection.config) {
            return self.http.translate(connection, request).await;
        }
        let text = self.ask(&connection.config, &prompts::translation(request)?, AiTask::Translate).await?;
        Ok(AiTranslation { text })
    }

    async fn rewrite(&self, connection: &AiConnection, request: &AiRewriteRequest) -> Result<AiRewrite, ErrorCode> {
        if !Self::cli_for_mail(&connection.config) {
            return self.http.rewrite(connection, request).await;
        }
        let task = if request.assist.is_some() { AiTask::Compose } else { AiTask::Rewrite };
        let text = self.ask(&connection.config, &prompts::rewrite(request)?, task).await?;
        Ok(AiRewrite { text })
    }

    async fn smart_replies(
        &self,
        connection: &AiConnection,
        request: &AiSmartReplyRequest,
    ) -> Result<AiSmartReplies, ErrorCode> {
        if !Self::cli_for_mail(&connection.config) {
            return self.http.smart_replies(connection, request).await;
        }
        let text = self.ask(&connection.config, &prompts::smart_replies(request)?, AiTask::SmartReplies).await?;
        Ok(prompts::read_smart_replies(&text, request))
    }
}

#[cfg(test)]
mod tests {
    use vietmail_core_types::{AI_DATA_BEGIN, AiLanguage};
    use vietmail_net::tls::TrustAnchors;

    use super::*;

    #[test]
    fn only_claude_code_answers_mail_and_every_other_provider_keeps_its_http_policy() {
        let http = HttpAiProvider::new(&TrustAnchors::default(), vietmail_net::ai::AI_TIMEOUT).unwrap().desktop(None);
        let router = AiRouter::new(Arc::new(http.clone()), Arc::new(AiCli::default()));
        for kind in AiProviderKind::ALL {
            let config = AiProviderConfig::new(kind, if kind.is_cli() { "" } else { "m" });
            let expected = if kind.is_cli() { kind == AiProviderKind::ClaudeCli } else { http.supports(&config) };
            assert_eq!(router.supports(&config), expected, "{kind:?}");
        }
    }

    #[test]
    fn the_task_instructions_come_before_the_data_in_the_one_message() {
        let request = AiSummaryRequest { content: "Họp lúc 9 giờ".into(), language: AiLanguage::Vietnamese };
        let text = task_message(&prompts::summary(&request).unwrap());
        let rules = text.find("JSON").unwrap();
        let data = text.rfind(AI_DATA_BEGIN).unwrap();
        assert!(rules < data && text.contains("Họp lúc 9 giờ"));
    }
}
