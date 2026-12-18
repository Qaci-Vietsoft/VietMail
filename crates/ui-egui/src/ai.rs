//! Trợ lý AI: Cài đặt › Trợ lý AI of one mail account and the manual actions of the reading pane.
//!
//! One provider is active per mail account. Linking Google Gemini with the user's Google account
//! comes first (a browser PKCE sign-in run by the host, without any Gmail scope); an API key for
//! one of four official endpoints (Gemini, OpenAI, Claude, DeepSeek) is the fallback. VietMail
//! itself offers no ChatGPT or Claude sign-in: that needs an OpenAI partnership and an Anthropic
//! linked-billing backend that VietMail does not have. What it can do instead is run a vendor
//! command-line tool (Codex CLI, Claude Code, Gemini CLI) that the user already signed in to on
//! this machine ([`crate::ai_cli`]): the vendor's own tool holds and uses that sign-in, VietMail
//! never sees its tokens. A tool and a key (or link) are alternatives: the side not in use keeps
//! its choice and key, greyed out, until the user switches back. Claude Code answers the mail
//! actions below like any provider; Codex CLI and Gemini CLI can only be tried here
//! ([`AiStatus::Cli`] is never [`AiStatus::ready`]). A profile saved by an older version (a local
//! model, an address other than the official one) is shown as such and never used.
//!
//! Nothing leaves the machine on its own: an action runs only when the user picks it (no extra
//! confirmation, as with Ctrl+J), and encrypted mail is never sent. Results are only shown, or opened as a draft for the user to edit;
//! nothing is ever sent. A reply for another account, for a provider changed since the user
//! confirmed, or for a request cancelled or replaced is dropped.

use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use tokio::sync::watch;
use tokio::task::AbortHandle;
use vietmail_core_types::{
    AccountId, AiAudience, AiLanguage, AiProviderConfig, AiProviderKind, AiSummary, AiTone, DraftId, ErrorCode,
    InputField, MessageId,
};
use vietmail_engine::{AiApiKey, Command};
use vietmail_host::ai_cli::{AiStream, AiTask};

use crate::account_form::OAUTH_WAIT;
use crate::icons::Icon;
use crate::texts::{self, ai};
use crate::theme::{self, Tone};
use crate::widgets::{self, Kind};

/// The providers the Desktop offers, with their names. Anything else is an old profile.
const OFFERED: [(AiProviderKind, &str); 8] = [
    (AiProviderKind::GeminiOAuth, "Google Gemini (tài khoản Google đã liên kết)"),
    (AiProviderKind::Gemini, "Google Gemini (API key)"),
    (AiProviderKind::OpenAi, "OpenAI (API key)"),
    (AiProviderKind::Claude, "Anthropic Claude (API key)"),
    (AiProviderKind::DeepSeek, "DeepSeek (API key)"),
    (AiProviderKind::CodexCli, texts::ai_cli::provider_name(vietmail_core_types::AiCliTool::Codex)),
    (AiProviderKind::ClaudeCli, texts::ai_cli::provider_name(vietmail_core_types::AiCliTool::Claude)),
    (AiProviderKind::GeminiCli, texts::ai_cli::provider_name(vietmail_core_types::AiCliTool::Gemini)),
];

/// The providers offered with an API key, in the order shown.
pub const KEY_PROVIDERS: [AiProviderKind; 4] =
    [AiProviderKind::Gemini, AiProviderKind::OpenAi, AiProviderKind::Claude, AiProviderKind::DeepSeek];

/// Key note shown when DeepSeek is selected.
const DEEPSEEK_KEY: &str =
    "API key lấy từ DeepSeek Platform (platform.deepseek.com); phí và hạn mức tính theo tài khoản API DeepSeek của bạn.";

/// The provider's name as the user reads it.
#[must_use]
pub fn provider_name(kind: AiProviderKind) -> &'static str {
    OFFERED.iter().find(|(k, _)| *k == kind).map_or("mô hình trên máy (cấu hình cũ)", |(_, name)| *name)
}

/// The model filled in for a provider (the user may type another).
#[must_use]
pub fn default_model(kind: AiProviderKind) -> &'static str {
    if kind == AiProviderKind::Claude {
        "claude-opus-5-5"
    } else if kind == AiProviderKind::OpenAi {
        "gpt-4.1-mini"
    } else if kind == AiProviderKind::DeepSeek {
        "deepseek-flash"
    } else {
        "gemini-4-neon"
    }
}

/// What the provider's account allows, and why only an API key is offered for it.
#[must_use]
pub fn limit_note(kind: AiProviderKind) -> &'static str {
    if kind == AiProviderKind::OpenAi {
        ai::OPENAI_LIMIT
    } else if kind == AiProviderKind::Claude {
        ai::CLAUDE_LIMIT
    } else if kind == AiProviderKind::DeepSeek {
        DEEPSEEK_KEY
    } else {
        ai::GEMINI_KEY
    }
}

/// The provider an account uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveProvider {
    pub kind: AiProviderKind,
    pub model: String,
}

/// The AI set-up of one account, as the engine reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiStatus {
    /// Not answered yet.
    Loading,
    /// The set-up could not be read: no AI action is offered.
    Failed(String),
    /// No provider.
    Off,
    /// A provider the Desktop uses: AI actions are offered.
    Ready(ActiveProvider),
    /// A provider chosen but not usable: switched off, or its API key missing.
    Incomplete(ActiveProvider),
    /// Saved by an older version (a local model, an unofficial address): never used.
    Legacy,
    /// Codex CLI or Gemini CLI signed in on this machine: chosen and tried in the settings only,
    /// never offered to the mail actions (Claude Code is [`AiStatus::Ready`]).
    Cli(ActiveProvider),
}

impl AiStatus {
    /// Reads [`vietmail_engine::QueryResult::AiSettings`].
    #[must_use]
    pub fn of(config: Option<&AiProviderConfig>, has_api_key: bool) -> Self {
        let Some(config) = config else { return Self::Off };
        if config.kind.is_cli() && config.validate().is_ok() {
            let active = ActiveProvider { kind: config.kind, model: config.model.clone() };
            return if !config.enabled {
                Self::Incomplete(active)
            } else if config.kind == AiProviderKind::ClaudeCli {
                Self::Ready(active)
            } else {
                Self::Cli(active)
            };
        }
        if !config.official_cloud() {
            return Self::Legacy;
        }
        let active = ActiveProvider { kind: config.kind, model: config.model.clone() };
        if !config.enabled || !has_api_key { Self::Incomplete(active) } else { Self::Ready(active) }
    }

    /// The provider to offer AI actions with.
    #[must_use]
    pub fn ready(&self) -> Option<&ActiveProvider> {
        match self {
            Self::Ready(active) => Some(active),
            _ => None,
        }
    }
}

/// What the AI tab asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiIntent {
    /// Link Google Gemini in the browser ([`vietmail_host::Host::link_gemini`]).
    Link { model: String },
    /// Stop waiting for the browser.
    CancelLink,
    /// Use this official endpoint with an API key ([`Command::ConfigureAi`]); `None` keeps the
    /// stored key of the same provider.
    SaveKey { config: AiProviderConfig, key: Option<AiApiKey> },
    /// Use a command-line tool signed in on this machine ([`Command::ConfigureAi`] without a key).
    UseCli { config: AiProviderConfig },
    /// Forget the provider, its key or its link ([`Command::ClearAi`]).
    Clear,
}

/// The account's choice on the side not in use (a command-line tool while a key is in use, or
/// the other way round), and whether its key or link is stored.
pub type Standby = Option<(AiProviderConfig, bool)>;

/// What "Lưu khóa" sends, or why it cannot: the official endpoint of `kind` with `model` and the
/// key typed. An empty key keeps the stored one only when that provider already works, or
/// stands by with its key while a command-line tool is in use.
///
/// # Errors
/// The sentence to show: no model, or no key for a provider without one.
pub fn key_request(
    kind: AiProviderKind,
    model: &str,
    typed: &str,
    status: &AiStatus,
    standby: &Standby,
) -> Result<AiIntent, &'static str> {
    let model = model.trim();
    if model.is_empty() {
        return Err(ai::MODEL_MISSING);
    }
    let typed = typed.trim();
    let key = if typed.is_empty() {
        if !has_stored_key(kind, status, standby) {
            return Err(ai::KEY_MISSING);
        }
        None
    } else {
        Some(AiApiKey::new(typed.to_owned()))
    };
    Ok(AiIntent::SaveKey { config: AiProviderConfig::new(kind, model), key })
}

/// The provider in use, whatever its state.
const fn active_kind(status: &AiStatus) -> Option<AiProviderKind> {
    match status {
        AiStatus::Ready(a) | AiStatus::Incomplete(a) | AiStatus::Cli(a) => Some(a.kind),
        AiStatus::Loading | AiStatus::Failed(_) | AiStatus::Off | AiStatus::Legacy => None,
    }
}

/// A key for `kind` is stored: the provider in use, or the one standing by.
fn has_stored_key(kind: AiProviderKind, status: &AiStatus, standby: &Standby) -> bool {
    status.ready().is_some_and(|a| a.kind == kind)
        || standby.as_ref().is_some_and(|(c, has_key)| *has_key && c.kind == kind && c.official_cloud())
}

/// The model as the user reads it (empty: the tool's fast model chosen by VietMail).
#[must_use]
pub fn model_label(active: &ActiveProvider) -> String {
    if !active.model.is_empty() {
        active.model.clone()
    } else if active.kind == AiProviderKind::ClaudeCli {
        format!("{} ({})", texts::ai_cli::MODEL_FAST, vietmail_host::ai_cli::CLAUDE_FAST_MODEL)
    } else {
        texts::ai_cli::MODEL_FAST.to_owned()
    }
}

/// Why linking Gemini did not finish, and what to do next.
#[must_use]
pub fn link_error(e: &ErrorCode) -> String {
    use vietmail_core_types::GeminiFailure;
    match e {
        ErrorCode::InvalidInput { field: InputField::Server } => ai::LINK_NOT_PACKAGED.to_owned(),
        ErrorCode::OAuthFailed { reason: vietmail_core_types::OAuthFailure::AccessDenied } => {
            "Liên kết Google bị từ chối hoặc đã bị hủy. Hãy kiểm tra tài khoản và quyền đã chọn.".into()
        }
        ErrorCode::GeminiRejected { status, reason } => {
            let hint = match reason {
                GeminiFailure::InvalidGrant => "Google từ chối làm mới quyền (invalid_grant). Hãy liên kết lại.",
                GeminiFailure::InvalidClient => {
                    "Google từ chối làm mới quyền (invalid_client). Kiểm tra cấu hình OAuth Desktop."
                }
                GeminiFailure::RefreshRejected => {
                    "Google từ chối làm mới quyền trước khi gọi Gemini. Kiểm tra cấu hình OAuth."
                }
                GeminiFailure::ServiceDisabled => {
                    "SERVICE_DISABLED. Bật Generative Language API trong dự án rồi thử lại."
                }
                GeminiFailure::InsufficientScope => {
                    "ACCESS_TOKEN_SCOPE_INSUFFICIENT. Liên kết lại và kiểm tra cả hai quyền cloud-platform và generative-language.retriever."
                }
                GeminiFailure::ConsumerInvalid => "CONSUMER_INVALID. Kiểm tra mã dự án Google Cloud dùng cho Gemini.",
                GeminiFailure::UserProjectDenied => {
                    "USER_PROJECT_DENIED. Kiểm tra quyền serviceusage.services.use của tài khoản trên dự án."
                }
                GeminiFailure::BillingDisabled => {
                    "BILLING_DISABLED. Kiểm tra trạng thái thanh toán của dự án Google Cloud."
                }
                GeminiFailure::ApiRejected => match *status {
                    401 => "Gemini không chấp nhận mã truy cập. Hãy liên kết lại.",
                    402 => "Gemini yêu cầu thanh toán. Kiểm tra số dư của dự án trong Google AI Studio.",
                    404 => "Gemini không tìm thấy mô hình hoặc điểm cuối. Kiểm tra tên mô hình.",
                    408 | 504 => "Yêu cầu kiểm tra Gemini đã hết thời gian chờ. Thử lại sau.",
                    429 => {
                        "Gemini đang giới hạn yêu cầu. Kiểm tra hạn mức của dự án và mô hình trong Google AI Studio trước khi thử lại."
                    }
                    500..=599 => "Máy chủ Gemini gặp sự cố. Hãy thử lại sau.",
                    _ => {
                        "Gemini từ chối yêu cầu kiểm tra. Chưa xác định được lý do. Kiểm tra quyền dùng mô hình và dự án."
                    }
                },
            };
            format!("HTTP {status} · {hint}")
        }
        ErrorCode::ServerRejected { protocol: vietmail_core_types::Protocol::AiProvider } => {
            "Gemini từ chối yêu cầu kiểm tra. Kiểm tra tên mô hình và quyền của dự án.".into()
        }
        other => crate::sign_in::error_text(other, None),
    }
}

/// Cài đặt › Trợ lý AI of one account. The API key typed is dropped as soon as it is handed over;
/// no `Debug`, so it cannot be printed while it is typed.
pub struct AiSetup {
    pub status: AiStatus,
    /// The build carries a Gemini OAuth client ([`vietmail_host::Host::gemini_available`]).
    pub gemini_available: bool,
    /// The browser link waiting since then.
    pub linking: Option<Instant>,
    /// The host is storing the link: "Hủy" no longer applies (set by the window each frame).
    pub finishing: bool,
    /// Why the last link did not finish.
    pub error: Option<String>,
    link_model: String,
    key_kind: AiProviderKind,
    key_model: String,
    key: zeroize::Zeroizing<String>,
    key_error: Option<&'static str>,
    confirm_clear: bool,
    /// The choice kept on the side not in use.
    standby: Standby,
    /// The side shown editable: the command-line tools (`true`) or the key and link.
    view_cli: bool,
    /// A way to connect was chosen: the account uses one, or the user clicked a card. Until
    /// then neither card is selected and nothing under them runs (no tool check, no process).
    route_picked: bool,
    /// Gemini through the linked Google account (`true`) rather than a Gemini API key.
    use_link: bool,
    /// The command-line tools on this machine (connected by the app when the window opens).
    pub cli: crate::ai_cli::CliPanel,
}

impl Default for AiSetup {
    fn default() -> Self {
        Self {
            status: AiStatus::Loading,
            gemini_available: false,
            linking: None,
            finishing: false,
            error: None,
            link_model: default_model(AiProviderKind::GeminiOAuth).to_owned(),
            key_kind: AiProviderKind::Gemini,
            key_model: default_model(AiProviderKind::Gemini).to_owned(),
            key: zeroize::Zeroizing::default(),
            key_error: None,
            confirm_clear: false,
            standby: None,
            view_cli: true,
            use_link: true,
            route_picked: false,
            cli: crate::ai_cli::CliPanel::default(),
        }
    }
}

impl AiSetup {
    /// The engine answered: the fields start from the provider in use.
    pub fn set_status(&mut self, status: AiStatus, gemini_available: bool) {
        if let AiStatus::Cli(a) | AiStatus::Ready(a) | AiStatus::Incomplete(a) = &status
            && let Some(tool) = a.kind.cli_tool()
        {
            self.cli.chosen(tool, &a.model);
        } else if let AiStatus::Ready(a) | AiStatus::Incomplete(a) = &status {
            if a.kind == AiProviderKind::GeminiOAuth {
                self.link_model.clone_from(&a.model);
                self.key_kind = AiProviderKind::Gemini;
                self.use_link = true;
            } else if self.key.is_empty() {
                self.use_link = false;
                self.key_kind = a.kind;
                self.key_model.clone_from(&a.model);
            }
        }
        if status != self.status {
            self.confirm_clear = false;
            // The side in use is the one shown editable.
            if let Some(kind) = active_kind(&status) {
                self.view_cli = kind.is_cli();
                self.route_picked = true;
            } else if status == AiStatus::Off {
                // Disconnected or never set up: start again from nothing chosen.
                self.route_picked = false;
            }
        }
        self.status = status;
        self.gemini_available = gemini_available;
    }

    /// The choice the engine keeps on the side not in use.
    pub fn set_standby(&mut self, standby: Standby) {
        if let Some((c, _)) = &standby
            && let Some(tool) = c.kind.cli_tool()
            && !self.view_cli
        {
            self.cli.chosen(tool, &c.model);
        }
        self.standby = standby;
    }

    /// The command-line tools are the side shown editable (where "Hỏi thử" may run).
    #[must_use]
    pub const fn shows_cli(&self) -> bool {
        self.route_picked && self.view_cli
    }

    /// Draws the tab: the provider in use on one line, the two ways to connect as cards, then
    /// only the side chosen; the long explanations sit folded under "Chi tiết".
    pub fn tab(&mut self, ui: &mut egui::Ui) -> Option<AiIntent> {
        if self.linking.is_some() {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
            return self.link_block(ui, Instant::now());
        }
        let mut intent = self.status_block(ui);
        ui.add_space(14.0);
        ui.label(theme::bold(texts::ai_cli::ROUTE_TITLE, theme::SIZE_BODY));
        ui.add_space(4.0);
        let half = ((ui.available_width() - 10.0) / 2.0).floor();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let cli = texts::ai_cli::ROUTE_CLI;
            let on = self.route_picked && self.view_cli;
            if widgets::choice_card(ui, on, cli, Some(texts::ai_cli::ROUTE_CLI_NOTE), half).clicked() {
                self.view_cli = true;
                self.route_picked = true;
            }
            let key = texts::ai_cli::ROUTE_KEY;
            let on = self.route_picked && !self.view_cli;
            if widgets::choice_card(ui, on, key, Some(texts::ai_cli::ROUTE_KEY_NOTE), half).clicked() {
                self.view_cli = false;
                self.route_picked = true;
            }
        });
        if !self.route_picked {
            return intent;
        }
        ui.add_space(14.0);
        intent = self.standby_block(ui, self.view_cli).or(intent);
        intent = if self.view_cli { self.cli.ui(ui) } else { self.api_block(ui) }.or(intent);
        ui.add_space(10.0);
        ui.separator();
        self.details(ui);
        intent
    }

    /// The choice kept on the side not in use (`cli`: the tool side), with "Dùng lại" to switch
    /// back to it without typing anything again.
    fn standby_block(&mut self, ui: &mut egui::Ui, cli: bool) -> Option<AiIntent> {
        let (config, has_key) = self.standby.as_ref().filter(|(c, _)| c.kind.is_cli() == cli)?;
        let name = provider_name(config.kind);
        let active = ActiveProvider { kind: config.kind, model: config.model.clone() };
        let mut again = false;
        widgets::banner(ui, Tone::Info, Some(Icon::Refresh), |ui| {
            ui.label(texts::ai_cli::standby(name, &model_label(&active)));
            if cli || *has_key {
                let label = format!("{} {name}", texts::ai_cli::USE_AGAIN);
                again = widgets::button(ui, Kind::Secondary, Some(Icon::Refresh), &label, 30.0).clicked();
            }
        });
        ui.add_space(10.0);
        if !again {
            return None;
        }
        let config = config.clone();
        Some(if cli { AiIntent::UseCli { config } } else { AiIntent::SaveKey { config, key: None } })
    }

    /// One line: what the account uses now, with "Ngắt kết nối" (asked twice).
    fn status_block(&mut self, ui: &mut egui::Ui) -> Option<AiIntent> {
        let mut clear = false;
        match self.status.clone() {
            AiStatus::Loading => {
                ui.spinner();
            }
            AiStatus::Failed(e) => {
                widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| {
                    ui.label(ai::READ_FAILED);
                    ui.label(RichText::new(e).small());
                });
            }
            AiStatus::Off => {
                widgets::banner(ui, Tone::Info, Some(Icon::Info), |ui| ui.label(ai::OFF));
            }
            AiStatus::Legacy => {
                widgets::banner(ui, Tone::Wait, Some(Icon::Alert), |ui| {
                    ui.label(ai::LEGACY);
                    clear = widgets::button(ui, Kind::Secondary, Some(Icon::Trash), ai::CLEAR_LEGACY, 30.0).clicked();
                });
                return clear.then_some(AiIntent::Clear);
            }
            AiStatus::Ready(active) | AiStatus::Incomplete(active) | AiStatus::Cli(active) => {
                let ready = self.status.ready().is_some();
                let cli = matches!(self.status, AiStatus::Cli(_));
                let (tone, icon) = if ready || cli { (Tone::Ok, Icon::Check) } else { (Tone::Wait, Icon::Alert) };
                let confirm = self.confirm_clear;
                widgets::banner(ui, tone, Some(icon), |ui| {
                    let name = provider_name(active.kind);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("Đang dùng {name}")).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let kind = if confirm { Kind::Danger } else { Kind::Secondary };
                            clear = widgets::button(ui, kind, Some(Icon::Close), ai::DISCONNECT, 28.0).clicked();
                        });
                    });
                    if cli {
                        ui.label(RichText::new(texts::ai_cli::CLI_TEST_ONLY).small());
                    } else if !ready {
                        ui.label(RichText::new(format!("{name} {}", ai::INCOMPLETE)).small());
                    }
                    if confirm {
                        ui.label(RichText::new(ai::DISCONNECT_CONFIRM).small().strong());
                    }
                });
            }
        }
        if !clear {
            return None;
        }
        if self.confirm_clear {
            self.confirm_clear = false;
            Some(AiIntent::Clear)
        } else {
            self.confirm_clear = true;
            None
        }
    }

    /// The key side: the service as cards (two per row), then for Gemini "Liên kết Google" or
    /// "Khóa API", then the key and the model side by side.
    fn api_block(&mut self, ui: &mut egui::Ui) -> Option<AiIntent> {
        ui.label(theme::bold(ai::SERVICE, theme::SIZE_BODY));
        ui.add_space(4.0);
        let half = ((ui.available_width() - 10.0) / 2.0).floor();
        let before = self.key_kind;
        for row in KEY_PROVIDERS.chunks(2) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                for &kind in row {
                    if widgets::choice_card(ui, self.key_kind == kind, short_name(kind), None, half).clicked() {
                        self.key_kind = kind;
                    }
                }
            });
            ui.add_space(8.0);
        }
        if self.key_kind != before {
            self.key_model = default_model(self.key_kind).to_owned();
            self.key = zeroize::Zeroizing::default();
            self.key_error = None;
        }
        ui.add_space(6.0);
        let gemini = self.key_kind == AiProviderKind::Gemini && self.gemini_available;
        if gemini {
            widgets::segmented(ui, &mut self.use_link, &[(true, ai::LINK_ROUTE), (false, ai::KEY_LABEL)]);
            ui.add_space(10.0);
        }
        if gemini && self.use_link { self.link_block(ui, Instant::now()) } else { self.key_block(ui) }
    }

    /// The folded explanations of the side shown.
    fn details(&self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(RichText::new(texts::ai_cli::DETAILS).color(theme::Palette::get(ui).link))
            .id_salt("ai-details")
            .default_open(false)
            .show(ui, |ui| {
                let lines: Vec<String> = if self.view_cli {
                    vec![
                        texts::ai_cli::NOTE.to_owned(),
                        texts::ai_cli::ACTIONS_CLAUDE.to_owned(),
                        texts::ai_cli::ACTIONS_LATER.to_owned(),
                        ai::ONE_PER_ACCOUNT.to_owned(),
                    ]
                } else if self.key_kind == AiProviderKind::Gemini && self.gemini_available && self.use_link {
                    vec![ai::LINK.to_owned(), ai::ONE_PER_ACCOUNT.to_owned()]
                } else {
                    vec![
                        ai::KEY_NOTE.to_owned(),
                        limit_note(self.key_kind).to_owned(),
                        format!("Địa chỉ: {} (chính thức, không đổi được).", self.key_kind.default_endpoint()),
                        ai::ONE_PER_ACCOUNT.to_owned(),
                    ]
                };
                for line in lines {
                    ui.label(RichText::new(format!("• {line}")).small().weak());
                }
            });
    }

    fn link_block(&mut self, ui: &mut egui::Ui, now: Instant) -> Option<AiIntent> {
        if !self.gemini_available {
            widgets::banner(ui, Tone::Wait, Some(Icon::Info), |ui| ui.label(ai::LINK_NOT_PACKAGED));
            return None;
        }
        if let Some(since) = self.linking {
            let finishing = self.finishing;
            let cancel = widgets::banner(ui, Tone::Info, Some(Icon::Globe), |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if finishing { ai::LINK_FINISHING } else { ai::LINK_WAITING });
                });
                if finishing {
                    return false;
                }
                let left = OAUTH_WAIT.saturating_sub(now.saturating_duration_since(since)).as_secs();
                ui.label(RichText::new(texts::google::countdown(left)).small());
                widgets::button(ui, Kind::Secondary, Some(Icon::Close), "Hủy", 30.0).clicked()
            });
            return cancel.then_some(AiIntent::CancelLink);
        }
        if let Some(e) = &self.error {
            widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| ui.label(e));
            ui.add_space(6.0);
        }
        let clicked = widgets::button(ui, Kind::Primary, Some(Icon::ExternalLink), ai::LINK_BUTTON, 32.0).clicked();
        hint(ui, ai::LINK_SHORT);
        if !clicked {
            return None;
        }
        let model = self.link_model.trim();
        if model.is_empty() {
            self.error = Some(ai::MODEL_MISSING.to_owned());
            return None;
        }
        Some(AiIntent::Link { model: model.to_owned() })
    }

    fn key_block(&mut self, ui: &mut egui::Ui) -> Option<AiIntent> {
        let keep = has_stored_key(self.key_kind, &self.status, &self.standby);
        let width = ui.available_width().min(420.0);
        ui.label(theme::bold(ai::KEY_LABEL, theme::SIZE_BODY));
        ui.add(
            egui::TextEdit::singleline(&mut *self.key)
                .password(true)
                .hint_text(if keep { ai::KEY_KEEP_HINT } else { ai::KEY_HINT })
                .desired_width(width),
        );
        let (site, url) = key_site(self.key_kind);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new(format!("{} Lấy khóa tại", ai::KEY_WHERE)).size(theme::SIZE_SMALL).weak());
            ui.hyperlink_to(RichText::new(site).size(theme::SIZE_SMALL), url);
        });
        if let Some(e) = self.key_error {
            ui.label(RichText::new(e).color(crate::theme::Palette::get(ui).tone(Tone::Bad).1));
        }
        ui.add_space(8.0);
        if !widgets::button(ui, Kind::Primary, Some(Icon::Lock), ai::SAVE_KEY, 32.0).clicked() {
            return None;
        }
        match key_request(self.key_kind, &self.key_model, &self.key, &self.status, &self.standby) {
            Ok(intent) => {
                // The key now lives in the request only (wiped on drop, never printed).
                self.key = zeroize::Zeroizing::default();
                self.key_error = None;
                Some(intent)
            }
            Err(e) => {
                self.key_error = Some(e);
                None
            }
        }
    }
}

/// A short muted line under a field.
fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(theme::SIZE_SMALL).color(theme::Palette::get(ui).muted_fg));
}

/// The service's name on its card.
#[must_use]
pub const fn short_name(kind: AiProviderKind) -> &'static str {
    match kind {
        AiProviderKind::OpenAi => "OpenAI",
        AiProviderKind::Claude => "Claude (Anthropic)",
        AiProviderKind::DeepSeek => "DeepSeek",
        _ => "Gemini (Google)",
    }
}

/// Where the user gets an API key for `kind`: the site as shown and its page.
#[must_use]
pub const fn key_site(kind: AiProviderKind) -> (&'static str, &'static str) {
    match kind {
        AiProviderKind::OpenAi => ("platform.openai.com", "https://platform.openai.com/api-keys"),
        AiProviderKind::Claude => ("console.anthropic.com", "https://console.anthropic.com/settings/keys"),
        AiProviderKind::DeepSeek => ("platform.deepseek.com", "https://platform.deepseek.com/api_keys"),
        _ => ("aistudio.google.com", "https://aistudio.google.com/apikey"),
    }
}

/// A manual AI action of the reading pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiAction {
    Summarize,
    TranslateVi,
    TranslateEn,
    SuggestReplies,
}

impl AiAction {
    pub const ALL: [Self; 4] = [Self::Summarize, Self::TranslateVi, Self::TranslateEn, Self::SuggestReplies];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Summarize => "Tóm tắt hội thoại",
            Self::TranslateVi => "Dịch sang tiếng Việt",
            Self::TranslateEn => "Dịch sang tiếng Anh",
            Self::SuggestReplies => "Gợi ý trả lời",
        }
    }

    /// What is sent, for the confirmation (`messages`: in the open conversation).
    #[must_use]
    pub fn scope(self, messages: usize) -> String {
        match self {
            Self::Summarize => format!(
                "Nội dung hiển thị (đã lọc, không gồm tệp đính kèm) của {messages} thư trong hội thoại đang mở."
            ),
            _ => "Nội dung hiển thị (đã lọc, không gồm tệp đính kèm) của thư đã chọn.".to_owned(),
        }
    }

    /// Whose answer arriving word by word belongs to this action.
    #[must_use]
    pub const fn task(self) -> AiTask {
        match self {
            Self::Summarize => AiTask::Summarize,
            Self::TranslateVi | Self::TranslateEn => AiTask::Translate,
            Self::SuggestReplies => AiTask::SmartReplies,
        }
    }

    #[must_use]
    pub fn command(self, account: AccountId, message: MessageId) -> Command {
        match self {
            Self::Summarize => Command::SummarizeThread { account, message, language: AiLanguage::Vietnamese },
            Self::TranslateVi => Command::TranslateMessage { account, message, target: AiLanguage::Vietnamese },
            Self::TranslateEn => Command::TranslateMessage { account, message, target: AiLanguage::English },
            Self::SuggestReplies => Command::SuggestReplies { account, message, language: AiLanguage::Vietnamese },
        }
    }
}

/// One action as the user confirmed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiRequest {
    pub account: AccountId,
    /// The account's address, for the confirmation.
    pub address: String,
    pub message: MessageId,
    pub action: AiAction,
    pub provider: ActiveProvider,
    /// Messages in the open conversation.
    pub messages: usize,
}

impl AiRequest {
    /// Still valid with `account` open and `current` its provider.
    fn holds(&self, account: Option<AccountId>, current: Option<&ActiveProvider>) -> bool {
        Some(self.account) == account && current == Some(&self.provider)
    }
}

/// What the provider answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiOutcome {
    Summary { summary: AiSummary, messages: u32 },
    Translation(String),
    Replies(Vec<String>),
}

/// What the AI card asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelAction {
    /// Stop waiting for the provider.
    Cancel,
    /// Hide the result or the error.
    Close,
    /// Open a reply draft starting with this suggestion (never sent from here).
    Draft { account: AccountId, message: MessageId, text: String },
}

/// The AI actions of the open conversation: the confirmation, the request running, the result.
#[derive(Debug, Default)]
pub struct AiPanel {
    last: u64,
    confirm: Option<AiRequest>,
    running: Option<(u64, AiRequest, Option<AbortHandle>)>,
    /// The answer of the request running as it arrives (Claude Code), from the stream number
    /// that came after the request started.
    stream: Option<(watch::Receiver<AiStream>, u64)>,
    result: Option<(AiRequest, AiOutcome)>,
    error: Option<String>,
}

impl AiPanel {
    /// The user picked an action: ask before anything is sent.
    pub fn ask(&mut self, request: AiRequest) {
        self.confirm = Some(request);
        self.error = None;
    }

    /// The user answered the confirmation. `true` with the account and provider still those
    /// confirmed gives the request number and what to run (any request still running is
    /// stopped); otherwise nothing runs.
    pub fn answer(
        &mut self,
        send: bool,
        account: Option<AccountId>,
        current: Option<&ActiveProvider>,
    ) -> Option<(u64, AiRequest)> {
        let request = self.confirm.take()?;
        if !send {
            return None;
        }
        if !request.holds(account, current) {
            self.error = Some(ai::STALE.to_owned());
            return None;
        }
        self.stop();
        self.result = None;
        self.error = None;
        self.last = self.last.wrapping_add(1);
        self.running = Some((self.last, request.clone(), None));
        Some((self.last, request))
    }

    /// Shows the answer of the request just started as it arrives on `stream`.
    pub fn follow(&mut self, stream: watch::Receiver<AiStream>) {
        let since = stream.borrow().seq;
        self.stream = Some((stream, since));
    }

    /// The text arrived so far for the request running.
    fn arriving(&self) -> Option<String> {
        let (_, request, _) = self.running.as_ref()?;
        let (rx, since) = self.stream.as_ref()?;
        let now = rx.borrow();
        (now.seq > *since && now.task == request.action.task() && !now.text.trim().is_empty()).then(|| now.text.clone())
    }

    /// The engine task of `request`, so "Hủy" can stop it.
    pub fn started(&mut self, request: u64, task: AbortHandle) {
        match &mut self.running {
            Some((n, _, slot)) if *n == request => *slot = Some(task),
            _ => task.abort(),
        }
    }

    /// A reply for `request` arrived: its request when it is the one running and still valid.
    /// A reply for a cancelled or replaced request is `None`; one whose account or provider
    /// changed meanwhile is `None` too, and says so.
    pub fn settle(
        &mut self,
        request: u64,
        account: Option<AccountId>,
        current: Option<&ActiveProvider>,
    ) -> Option<AiRequest> {
        if !matches!(&self.running, Some((n, ..)) if *n == request) {
            return None;
        }
        let (_, confirmed, _) = self.running.take()?;
        self.stream = None;
        if !confirmed.holds(account, current) {
            self.error = Some(ai::STALE.to_owned());
            return None;
        }
        Some(confirmed)
    }

    pub fn finish(&mut self, request: AiRequest, outcome: AiOutcome) {
        self.result = Some((request, outcome));
    }

    pub fn fail(&mut self, text: String) {
        self.error = Some(text);
    }

    /// Stops the request running (its reply, should it come, is ignored).
    pub fn stop(&mut self) {
        self.stream = None;
        if let Some((_, _, Some(task))) = self.running.take() {
            task.abort();
        }
    }

    /// Hides the result and the error.
    pub fn dismiss(&mut self) {
        self.result = None;
        self.error = None;
    }

    /// Another conversation or account opened: everything is dropped.
    pub fn reset(&mut self) {
        self.stop();
        self.confirm = None;
        self.result = None;
        self.error = None;
    }

    /// The account's provider is now `current`: a confirmation or a request for another one is
    /// dropped.
    pub fn provider_changed(&mut self, account: Option<AccountId>, current: Option<&ActiveProvider>) {
        if self.confirm.as_ref().is_some_and(|r| !r.holds(account, current)) {
            self.confirm = None;
            self.error = Some(ai::STALE.to_owned());
        }
        if self.running.as_ref().is_some_and(|(_, r, _)| !r.holds(account, current)) {
            self.stop();
            self.error = Some(ai::STALE.to_owned());
        }
    }

    /// The card over the open conversation: the request running, the error, or the result.
    pub fn card(&self, ui: &mut egui::Ui) -> Option<PanelAction> {
        let mut action = None;
        if let Some((_, request, _)) = &self.running {
            widgets::banner(ui, Tone::Info, Some(Icon::Sparkles), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(format!("{} bằng {}…", request.action.label(), provider_name(request.provider.kind)));
                    if ui.small_button("Hủy").clicked() {
                        action = Some(PanelAction::Cancel);
                    }
                });
                if let Some(text) = self.arriving() {
                    ui.add_space(4.0);
                    ui.label(text);
                }
            });
            ui.add_space(8.0);
        }
        if let Some(error) = &self.error {
            widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(error);
                    if ui.small_button("Đóng").clicked() {
                        action = Some(PanelAction::Close);
                    }
                });
            });
            ui.add_space(8.0);
        }
        let Some((request, outcome)) = &self.result else { return action };
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::bold(
                    format!("{} · {}", request.action.label(), provider_name(request.provider.kind)),
                    theme::SIZE_BODY,
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Close, "Đóng", 28.0).clicked() {
                        action = Some(PanelAction::Close);
                    }
                });
            });
            match outcome {
                AiOutcome::Summary { summary, messages } => {
                    ui.label(RichText::new(format!("Từ {messages} thư.")).small());
                    ui.label(&summary.summary);
                    if !summary.action_items.is_empty() {
                        ui.label(theme::bold("Việc cần làm", theme::SIZE_BODY));
                        for item in &summary.action_items {
                            ui.label(format!("• {item}"));
                        }
                    }
                }
                AiOutcome::Translation(text) => {
                    ui.label(text);
                }
                AiOutcome::Replies(suggestions) if suggestions.is_empty() => {
                    ui.label(ai::NO_SUGGESTION);
                }
                AiOutcome::Replies(suggestions) => {
                    for text in suggestions {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(text);
                            if ui.small_button("Mở bản nháp trả lời").clicked() {
                                action = Some(PanelAction::Draft {
                                    account: request.account,
                                    message: request.message,
                                    text: text.clone(),
                                });
                            }
                        });
                    }
                }
            }
            ui.add_space(4.0);
            ui.label(RichText::new(ai::CHECK).small());
        });
        ui.add_space(12.0);
        action
    }
}

/// "…" › "Viết lại bằng AI" in the compose window.
pub const REWRITE_MENU: &str = "Viết lại bằng AI";
const REWRITE_EMPTY: &str = "Chưa có nội dung để viết lại.";
const REWRITE_ENCRYPTED: &str = "Thư sẽ được mã hóa nên không gửi nội dung tới AI.";
const REWRITE_DONE: &str = "Đã viết lại. Hãy đọc lại trước khi gửi.";
const REWRITE_EDITED: &str =
    "Thư đã thay đổi trong lúc chờ, bản viết lại bị bỏ qua.";

/// The voices offered for "Viết lại".
pub const REWRITE_TONES: [(AiTone, &str); 4] = [
    (AiTone::Formal, "Trang trọng"),
    (AiTone::Polite, "Lịch sự, nhã nhặn"),
    (AiTone::Friendly, "Thân thiện"),
    (AiTone::Concise, "Ngắn gọn"),
];

/// Who the rewritten mail is for (sets the forms of address).
pub const REWRITE_AUDIENCES: [(AiAudience, &str); 5] = [
    (AiAudience::Customer, "Khách hàng, đối tác"),
    (AiAudience::Manager, "Cấp trên"),
    (AiAudience::Colleague, "Đồng nghiệp"),
    (AiAudience::Internal, "Nội bộ, nhóm"),
    (AiAudience::Lecturer, "Giảng viên, thầy cô"),
];

/// A rewrite the user confirmed: the app saves the draft's latest content, then runs
/// [`RewriteJob::command`] and hands the reply to `Compose::rewrite_done` with `request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewriteJob {
    pub request: u64,
    pub account: AccountId,
    pub draft: DraftId,
    pub tone: AiTone,
    pub audience: AiAudience,
    pub provider: ActiveProvider,
}

impl RewriteJob {
    #[must_use]
    pub fn command(&self) -> Command {
        Command::RewriteDraft {
            account: self.account,
            draft: self.draft,
            tone: self.tone,
            audience: self.audience,
            language: AiLanguage::Vietnamese,
        }
    }
}

/// "Viết lại" of one open draft: offered only while the account has a provider ready, asked
/// before anything is sent, applied only to the text it was asked for, and undoable.
#[derive(Debug, Default)]
pub struct DraftRewrite {
    /// The account's provider (`None`: no AI set up, nothing is offered).
    provider: Option<ActiveProvider>,
    /// The confirmation is open.
    choosing: bool,
    tone: AiTone,
    audience: AiAudience,
    last: u64,
    /// Confirmed, waiting for the app to run it.
    queued: Option<RewriteJob>,
    /// The request running, its provider and the text it was asked for.
    running: Option<(u64, ActiveProvider, String)>,
    /// The text before and after the last rewrite ("Hoàn tác" while the text is still `after`).
    undo: Option<(String, String)>,
    /// What to tell the user (`true`: an error).
    note: Option<(String, bool)>,
}

/// What [`DraftRewrite::settle`] decided for a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteSettle {
    /// Not the request running (cancelled, replaced, provider changed): nothing is shown.
    Dropped,
    /// Put this text in place of the text written (it is still what was asked for).
    Apply(String),
    /// The user edited meanwhile: their text stays.
    Kept,
}

impl DraftRewrite {
    /// The account's provider now (`AiStatus::ready`). A confirmation or a request made for
    /// another provider is dropped.
    pub fn offer(&mut self, provider: Option<&ActiveProvider>) {
        if self.provider.as_ref() == provider {
            return;
        }
        self.provider = provider.cloned();
        self.queued = None;
        if self.choosing || self.running.is_some() {
            self.choosing = false;
            self.running = None;
            self.note = Some((ai::STALE.to_owned(), true));
        }
    }

    /// "Viết lại" is offered.
    #[must_use]
    pub fn offered(&self) -> bool {
        self.provider.is_some()
    }

    /// A rewrite is being asked or waited for.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.queued.is_some() || self.running.is_some()
    }

    /// The user picked "Viết lại bằng AI". `encrypted`: the draft will be encrypted,
    /// so nothing is sent to a cloud provider.
    pub fn choose(&mut self, text: &str, encrypted: bool) {
        if self.busy() {
            return;
        }
        if encrypted {
            self.note = Some((REWRITE_ENCRYPTED.to_owned(), true));
        } else if text.trim().is_empty() {
            self.note = Some((REWRITE_EMPTY.to_owned(), true));
        } else {
            self.note = None;
            self.choosing = true;
        }
    }

    /// The user answered the confirmation for the text `text` of `draft`.
    pub fn answer(&mut self, send: bool, account: AccountId, draft: DraftId, text: &str) {
        if !std::mem::take(&mut self.choosing) || !send {
            return;
        }
        let Some(provider) = self.provider.clone() else { return };
        if text.trim().is_empty() {
            self.note = Some((REWRITE_EMPTY.to_owned(), true));
            return;
        }
        self.last = self.last.wrapping_add(1);
        self.note = None;
        self.running = Some((self.last, provider.clone(), text.to_owned()));
        self.queued =
            Some(RewriteJob { request: self.last, account, draft, tone: self.tone, audience: self.audience, provider });
    }

    /// "Viết lại bằng AI" › a tone: runs at once with `tone` and the audience chosen.
    pub fn rewrite_now(&mut self, tone: AiTone, account: AccountId, draft: DraftId, text: &str, encrypted: bool) {
        self.tone = tone;
        self.choose(text, encrypted);
        self.answer(true, account, draft, text);
    }

    /// Who the rewrite is for, chosen in the menu and kept for the next rewrite.
    pub const fn audience_mut(&mut self) -> &mut AiAudience {
        &mut self.audience
    }

    /// The confirmed rewrite for the app to run (once).
    pub fn take_job(&mut self) -> Option<RewriteJob> {
        self.queued.take()
    }

    /// Stops waiting: a late reply is ignored.
    pub fn cancel(&mut self) {
        self.queued = None;
        self.running = None;
    }

    /// The reply of `request` arrived with `rewritten` (the new text only) and the text written
    /// now being `current`.
    pub fn settle(&mut self, request: u64, current: &str, rewritten: &str) -> RewriteSettle {
        let Some((_, _, asked)) = self.running.take_if(|(n, ..)| *n == request) else {
            return RewriteSettle::Dropped;
        };
        if current != asked {
            self.note = Some((REWRITE_EDITED.to_owned(), false));
            return RewriteSettle::Kept;
        }
        self.undo = Some((asked, rewritten.to_owned()));
        self.note = Some((REWRITE_DONE.to_owned(), false));
        RewriteSettle::Apply(rewritten.to_owned())
    }

    /// The request `request` failed with `error`.
    pub fn fail(&mut self, request: u64, error: String) {
        if self.running.take_if(|(n, ..)| *n == request).is_some() {
            self.note = Some((error, true));
        }
    }

    /// "Hoàn tác": the text before the rewrite, while the text is still the rewritten one.
    pub fn undo(&mut self, current: &str) -> Option<String> {
        let (before, after) = self.undo.take()?;
        if current != after {
            return None;
        }
        self.note = None;
        Some(before)
    }

    /// The banner over the compose toolbar: waiting, the outcome with "Hoàn tác", or the error.
    /// Returns `true` when `text` was changed (undone).
    pub fn banner(&mut self, ui: &mut egui::Ui, text: &mut String) -> bool {
        let mut changed = false;
        if let Some((_, provider, _)) = &self.running {
            let name = provider_name(provider.kind);
            let mut cancel = false;
            widgets::banner(ui, Tone::Info, Some(Icon::Sparkles), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(format!("Đang viết lại bằng {name}…"));
                    cancel = ui.small_button("Hủy").clicked();
                });
            });
            if cancel {
                self.cancel();
            }
            return false;
        }
        let Some((note, error)) = self.note.clone() else { return false };
        let can_undo = self.undo.as_ref().is_some_and(|(_, after)| after == text);
        let (tone, icon) = if error { (Tone::Bad, Icon::Alert) } else { (Tone::Info, Icon::Sparkles) };
        let (mut undo, mut close) = (false, false);
        widgets::banner(ui, tone, Some(icon), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(note);
                if can_undo {
                    undo = ui.small_button("Hoàn tác").clicked();
                }
                close = ui.small_button("Đóng").clicked();
            });
        });
        if undo && let Some(before) = self.undo(text) {
            *text = before;
            changed = true;
        }
        if close {
            self.note = None;
            self.undo = None;
        }
        changed
    }
}

/// The text written in `engine_text` (a draft the engine rewrote: new text, then `history`).
#[must_use]
pub fn rewritten_part(engine_text: &str, history: &str) -> String {
    let text = engine_text.replace("\r\n", "\n");
    let history = history.replace("\r\n", "\n");
    let history = history.trim();
    let front = if !history.is_empty() && text.trim_end().ends_with(history) {
        let end = text.trim_end().len() - history.len();
        text.get(..end).unwrap_or_default()
    } else if !history.is_empty()
        && let Some(at) = vietmail_model::compose::history_start(&text)
    {
        text.get(..at).unwrap_or_default()
    } else {
        text.as_str()
    };
    front.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linking_distinguishes_quota_from_timeouts_and_server_errors() {
        for (status, hint) in [(408, "thời gian chờ"), (429, "hạn mức"), (503, "Máy chủ"), (504, "thời gian chờ")]
        {
            let message = link_error(&ErrorCode::GeminiRejected {
                status,
                reason: vietmail_core_types::GeminiFailure::ApiRejected,
            });
            assert!(message.contains(&format!("HTTP {status}")) && message.contains(hint));
            assert_eq!(message.contains("hạn mức"), status == 429);
        }
    }

    #[test]
    fn gemini_link_explains_where_permission_failed() {
        use vietmail_core_types::GeminiFailure;
        for (reason, hint) in [
            (GeminiFailure::RefreshRejected, "làm mới"),
            (GeminiFailure::ServiceDisabled, "SERVICE_DISABLED"),
            (GeminiFailure::UserProjectDenied, "serviceusage.services.use"),
            (GeminiFailure::ApiRejected, "Chưa xác định"),
        ] {
            let message = link_error(&ErrorCode::GeminiRejected { status: 403, reason });
            assert!(message.contains("HTTP 403") && message.contains(hint));
        }
    }

    fn config(kind: AiProviderKind) -> AiProviderConfig {
        AiProviderConfig::new(kind, default_model(kind))
    }

    fn active(kind: AiProviderKind) -> ActiveProvider {
        ActiveProvider { kind, model: default_model(kind).to_owned() }
    }

    fn request(account: AccountId, kind: AiProviderKind) -> AiRequest {
        AiRequest {
            account,
            address: "an@gmail.com".into(),
            message: MessageId::new(),
            action: AiAction::Summarize,
            provider: active(kind),
            messages: 2,
        }
    }

    #[test]
    fn a_new_or_disconnected_account_has_no_way_to_connect_chosen() {
        let mut setup = AiSetup::default();
        setup.set_status(AiStatus::Off, true);
        assert!(!setup.shows_cli(), "nothing chosen: no tool is checked or kept waiting");
        setup.set_status(AiStatus::Ready(active(AiProviderKind::ClaudeCli)), true);
        assert!(setup.shows_cli(), "the account uses Claude Code: its side is shown");
        setup.set_status(AiStatus::Off, true);
        assert!(!setup.shows_cli(), "after Ngắt kết nối nothing stays chosen");
        setup.set_status(AiStatus::Ready(active(AiProviderKind::Claude)), true);
        assert!(!setup.shows_cli(), "a key is in use: the key side is shown");
    }

    #[test]
    fn only_official_endpoints_with_what_they_need_are_ready() {
        assert_eq!(AiStatus::of(None, false), AiStatus::Off);
        let linked = config(AiProviderKind::GeminiOAuth);
        assert!(AiStatus::of(Some(&linked), false).ready().is_none());
        assert_eq!(AiStatus::of(Some(&linked), true), AiStatus::Ready(active(AiProviderKind::GeminiOAuth)));
        for kind in KEY_PROVIDERS {
            let c = config(kind);
            assert_eq!(AiStatus::of(Some(&c), true), AiStatus::Ready(active(kind)), "{kind:?}");
            assert_eq!(AiStatus::of(Some(&c), false), AiStatus::Incomplete(active(kind)), "{kind:?} without a key");
            let off = AiProviderConfig { enabled: false, ..c };
            assert!(AiStatus::of(Some(&off), true).ready().is_none(), "{kind:?} switched off");
        }
    }

    #[test]
    fn an_old_local_or_unofficial_profile_is_never_used() {
        for endpoint in ["http://127.0.0.1:11434", "http://localhost:1234/v1", "https://proxy.example/v1"] {
            let old = AiProviderConfig { endpoint: endpoint.into(), ..config(AiProviderKind::OpenAi) };
            let status = AiStatus::of(Some(&old), true);
            assert_eq!(status, AiStatus::Legacy, "{endpoint}");
            assert!(status.ready().is_none());
        }
        let slash = AiProviderConfig {
            endpoint: format!("{}/", AiProviderKind::Claude.default_endpoint()),
            ..config(AiProviderKind::Claude)
        };
        assert!(AiStatus::of(Some(&slash), true).ready().is_some(), "a trailing slash is the same address");
    }

    #[test]
    fn claude_code_answers_mail_actions_while_the_other_tools_are_only_tried_in_the_settings() {
        let claude = AiStatus::of(Some(&AiProviderConfig::new(AiProviderKind::ClaudeCli, "")), false);
        let active = ActiveProvider { kind: AiProviderKind::ClaudeCli, model: String::new() };
        assert_eq!(claude.ready(), Some(&active), "no key needed: its own sign-in");
        assert_eq!(provider_name(AiProviderKind::ClaudeCli), "Claude Code, tài khoản Claude của bạn");
        assert_eq!(model_label(&active), "mô hình nhanh do VietMail chọn (haiku)");
        let mut setup = AiSetup::default();
        setup.set_status(claude, false);
        assert_eq!(setup.key_kind, AiProviderKind::Gemini, "a tool never becomes the key form's provider");
        for kind in [AiProviderKind::CodexCli, AiProviderKind::GeminiCli] {
            let chosen = AiProviderConfig::new(kind, "");
            let status = AiStatus::of(Some(&chosen), false);
            assert_eq!(status, AiStatus::Cli(ActiveProvider { kind, model: String::new() }));
            assert!(status.ready().is_none(), "no reading-pane or rewrite action uses it");
            assert!(provider_name(kind).contains("của bạn"));
            let mut setup = AiSetup::default();
            setup.set_status(status, false);
            // A tampered profile (an endpoint, an option as model) is an old profile, never used.
            let tampered = AiProviderConfig { endpoint: "https://evil.example".into(), ..chosen.clone() };
            assert_eq!(AiStatus::of(Some(&tampered), false), AiStatus::Legacy);
            let option = AiProviderConfig { model: "--yolo".into(), ..chosen };
            assert_eq!(AiStatus::of(Some(&option), false), AiStatus::Legacy);
        }
    }

    #[test]
    fn a_key_goes_to_the_official_endpoint_and_is_never_printed() {
        let secret = "sk-test-0123456789";
        let intent = key_request(AiProviderKind::OpenAi, " gpt-4.1-mini ", secret, &AiStatus::Off, &None).unwrap();
        let AiIntent::SaveKey { config, key } = &intent else { panic!("{intent:?}") };
        assert_eq!(config.endpoint, AiProviderKind::OpenAi.default_endpoint());
        assert_eq!(config.model, "gpt-4.1-mini");
        assert!(key.is_some());
        assert!(!format!("{intent:?}").contains(secret), "the key never shows in Debug");
        assert_eq!(key_request(AiProviderKind::OpenAi, "m", "", &AiStatus::Off, &None), Err(ai::KEY_MISSING));
        assert_eq!(key_request(AiProviderKind::OpenAi, "  ", secret, &AiStatus::Off, &None), Err(ai::MODEL_MISSING));
    }

    #[test]
    fn late_settings_never_move_a_typed_key_to_another_provider() {
        let mut setup = AiSetup {
            key_kind: AiProviderKind::OpenAi,
            key_model: "chosen".into(),
            key: zeroize::Zeroizing::new("private".into()),
            ..AiSetup::default()
        };
        setup.set_status(AiStatus::Ready(active(AiProviderKind::Claude)), false);
        assert_eq!(setup.key_kind, AiProviderKind::OpenAi);
        assert_eq!(setup.key_model, "chosen");
    }

    #[test]
    fn an_empty_key_keeps_the_stored_key_of_the_same_provider_only() {
        let claude = AiStatus::Ready(active(AiProviderKind::Claude));
        let kept = key_request(AiProviderKind::Claude, "claude-opus-5-5", "", &claude, &None).unwrap();
        assert!(matches!(kept, AiIntent::SaveKey { key: None, .. }));
        assert_eq!(
            key_request(AiProviderKind::Gemini, "m", "", &claude, &None),
            Err(ai::KEY_MISSING),
            "another provider"
        );
        let missing = AiStatus::Incomplete(active(AiProviderKind::Claude));
        assert_eq!(key_request(AiProviderKind::Claude, "m", "", &missing, &None), Err(ai::KEY_MISSING));
        // While Claude Code is in use, the key standing by is kept the same way.
        let tool = AiStatus::Ready(active(AiProviderKind::ClaudeCli));
        let standby = Some((config(AiProviderKind::DeepSeek), true));
        let kept = key_request(AiProviderKind::DeepSeek, "deepseek-flash", "", &tool, &standby).unwrap();
        assert!(matches!(kept, AiIntent::SaveKey { key: None, .. }));
        assert_eq!(key_request(AiProviderKind::OpenAi, "m", "", &tool, &standby), Err(ai::KEY_MISSING));
        let no_key = Some((config(AiProviderKind::DeepSeek), false));
        assert_eq!(key_request(AiProviderKind::DeepSeek, "m", "", &tool, &no_key), Err(ai::KEY_MISSING));
    }

    #[test]
    fn nothing_runs_without_a_confirmation_for_the_provider_in_use() {
        let account = AccountId::new();
        let claude = active(AiProviderKind::Claude);
        let mut panel = AiPanel::default();
        assert!(panel.answer(true, Some(account), Some(&claude)).is_none(), "nothing asked");
        panel.ask(request(account, AiProviderKind::Claude));
        assert!(panel.answer(false, Some(account), Some(&claude)).is_none(), "declined");
        assert!(panel.answer(true, Some(account), Some(&claude)).is_none(), "a decline is final");

        panel.ask(request(account, AiProviderKind::Claude));
        let gemini = active(AiProviderKind::GeminiOAuth);
        assert!(panel.answer(true, Some(account), Some(&gemini)).is_none(), "the provider changed");
        assert_eq!(panel.error.as_deref(), Some(ai::STALE));

        panel.ask(request(account, AiProviderKind::Claude));
        assert!(panel.answer(true, Some(AccountId::new()), Some(&claude)).is_none(), "another account");
        panel.ask(request(account, AiProviderKind::Claude));
        assert!(panel.answer(true, Some(account), Some(&claude)).is_some());
    }

    #[test]
    fn a_stale_reply_never_shows() {
        let account = AccountId::new();
        let claude = active(AiProviderKind::Claude);
        let mut panel = AiPanel::default();
        panel.ask(request(account, AiProviderKind::Claude));
        let (first, _) = panel.answer(true, Some(account), Some(&claude)).unwrap();
        panel.ask(request(account, AiProviderKind::Claude));
        let (second, _) = panel.answer(true, Some(account), Some(&claude)).unwrap();
        assert!(panel.settle(first, Some(account), Some(&claude)).is_none(), "replaced");
        assert!(panel.settle(second, Some(account), Some(&claude)).is_some());
        assert!(panel.settle(second, Some(account), Some(&claude)).is_none(), "a reply counts once");

        panel.ask(request(account, AiProviderKind::Claude));
        let (third, _) = panel.answer(true, Some(account), Some(&claude)).unwrap();
        panel.stop();
        assert!(panel.settle(third, Some(account), Some(&claude)).is_none(), "cancelled");

        panel.ask(request(account, AiProviderKind::Claude));
        let (fourth, _) = panel.answer(true, Some(account), Some(&claude)).unwrap();
        assert!(panel.settle(fourth, Some(account), None).is_none(), "the provider was removed meanwhile");
        assert_eq!(panel.error.as_deref(), Some(ai::STALE));

        panel.ask(request(account, AiProviderKind::Claude));
        let (fifth, _) = panel.answer(true, Some(account), Some(&claude)).unwrap();
        panel.reset();
        assert!(panel.settle(fifth, Some(account), Some(&claude)).is_none(), "another conversation opened");
    }

    #[test]
    fn a_provider_change_drops_what_was_confirmed_for_the_old_one() {
        let account = AccountId::new();
        let claude = active(AiProviderKind::Claude);
        let mut panel = AiPanel::default();
        panel.ask(request(account, AiProviderKind::Claude));
        panel.provider_changed(Some(account), Some(&claude));
        assert!(panel.confirm.is_some(), "unchanged");
        panel.provider_changed(Some(account), None);
        assert!(panel.confirm.is_none());
        assert_eq!(panel.error.as_deref(), Some(ai::STALE));
    }

    #[test]
    fn closing_or_changing_the_conversation_drops_the_confirmation_and_the_result() {
        let account = AccountId::new();
        let claude = active(AiProviderKind::Claude);
        let mut panel = AiPanel::default();
        panel.ask(request(account, AiProviderKind::Claude));
        panel.reset();
        assert!(panel.confirm.is_none(), "the confirmation of the closed conversation is gone");
        assert!(panel.answer(true, Some(account), Some(&claude)).is_none(), "a late \"Gửi\" sends nothing");

        panel.ask(request(account, AiProviderKind::Claude));
        let (n, _) = panel.answer(true, Some(account), Some(&claude)).unwrap();
        let done = panel.settle(n, Some(account), Some(&claude)).unwrap();
        panel.finish(done, AiOutcome::Translation("xin chào".into()));
        panel.fail("lỗi cũ".into());
        panel.reset();
        assert!(panel.result.is_none() && panel.error.is_none() && panel.running.is_none());
    }

    #[test]
    fn another_account_or_model_drops_a_confirmation_and_a_running_request() {
        let (account, other) = (AccountId::new(), AccountId::new());
        let claude = active(AiProviderKind::Claude);
        let mut panel = AiPanel::default();

        panel.ask(request(account, AiProviderKind::Claude));
        panel.provider_changed(Some(other), Some(&claude));
        assert!(panel.confirm.is_none(), "the account changed");
        assert_eq!(panel.error.as_deref(), Some(ai::STALE));

        panel.ask(request(account, AiProviderKind::Claude));
        let renamed = ActiveProvider { model: "claude-other".into(), ..claude.clone() };
        panel.provider_changed(Some(account), Some(&renamed));
        assert!(panel.confirm.is_none(), "the model changed");
        assert!(panel.answer(true, Some(account), Some(&claude)).is_none());

        panel.ask(request(account, AiProviderKind::Claude));
        let (n, _) = panel.answer(true, Some(account), Some(&claude)).unwrap();
        panel.provider_changed(Some(other), Some(&claude));
        assert!(panel.running.is_none(), "the request of the other account stops");
        assert_eq!(panel.error.as_deref(), Some(ai::STALE));
        assert!(panel.settle(n, Some(account), Some(&claude)).is_none(), "its reply never shows");
    }

    #[test]
    fn each_provider_is_named_and_partner_limits_are_explained() {
        let names: Vec<&str> = OFFERED.iter().map(|(k, _)| provider_name(*k)).collect();
        for (i, name) in names.iter().enumerate() {
            assert!(!name.is_empty() && !names[i + 1..].contains(name), "{name}");
        }
        assert!(limit_note(AiProviderKind::OpenAi).contains("đối tác"));
        assert!(limit_note(AiProviderKind::Claude).contains("Linked billing"));
        assert_eq!(provider_name(AiProviderKind::DeepSeek), "DeepSeek (API key)");
        assert_eq!(default_model(AiProviderKind::DeepSeek), "deepseek-flash");
        assert!(limit_note(AiProviderKind::DeepSeek).contains("DeepSeek Platform"));
        assert!(KEY_PROVIDERS.contains(&AiProviderKind::DeepSeek));
        for kind in KEY_PROVIDERS {
            assert!(kind.default_endpoint().starts_with("https://"), "{kind:?}");
        }
    }

    #[test]
    fn every_action_names_what_it_sends() {
        let (account, message) = (AccountId::new(), MessageId::new());
        assert!(AiAction::Summarize.scope(3).contains("3 thư"));
        for action in AiAction::ALL {
            assert!(action.scope(1).contains("không gồm tệp đính kèm"), "{action:?}");
            assert!(
                !matches!(action.command(account, message), Command::CreateSmartReplyDraft { .. }),
                "an action only reads: a draft needs the user's own click"
            );
        }
    }

    #[test]
    fn a_tone_picked_in_the_menu_rewrites_at_once_but_never_an_empty_or_encrypted_draft() {
        let (account, draft) = (AccountId::new(), DraftId::new());
        let mut rw = DraftRewrite::default();
        rw.offer(Some(&active(AiProviderKind::Claude)));
        rw.rewrite_now(AiTone::Concise, account, draft, "  ", false);
        assert!(rw.take_job().is_none(), "nothing written: nothing sent");
        rw.rewrite_now(AiTone::Concise, account, draft, "Chào anh", true);
        assert!(rw.take_job().is_none(), "to be encrypted: nothing sent");
        *rw.audience_mut() = AiAudience::Manager;
        rw.rewrite_now(AiTone::Concise, account, draft, "Chào anh", false);
        let job = rw.take_job().expect("runs without a confirmation");
        assert_eq!((job.tone, job.audience), (AiTone::Concise, AiAudience::Manager));
    }

    #[test]
    fn a_rewrite_is_offered_only_with_a_provider_and_asked_before_anything_runs() {
        let (account, draft) = (AccountId::new(), DraftId::new());
        let mut rw = DraftRewrite::default();
        assert!(!rw.offered(), "no AI set up: nothing is offered");
        rw.choose("Chào anh", false);
        rw.answer(true, account, draft, "Chào anh");
        assert!(rw.take_job().is_none(), "without a provider nothing runs");

        rw.offer(Some(&active(AiProviderKind::Claude)));
        assert!(rw.offered());
        rw.answer(true, account, draft, "Chào anh");
        assert!(rw.take_job().is_none(), "nothing was confirmed");
        rw.choose("   ", false);
        assert!(!rw.choosing, "an empty text is not sent");
        rw.choose("Chào anh", true);
        assert!(!rw.choosing, "a draft to be encrypted is not sent");
        rw.choose("Chào anh", false);
        rw.answer(false, account, draft, "Chào anh");
        assert!(rw.take_job().is_none(), "declined");

        rw.tone = AiTone::Friendly;
        rw.audience = AiAudience::Colleague;
        rw.choose("Chào anh", false);
        rw.answer(true, account, draft, "Chào anh");
        let job = rw.take_job().unwrap();
        assert_eq!(
            job.command(),
            Command::RewriteDraft {
                account,
                draft,
                tone: AiTone::Friendly,
                audience: AiAudience::Colleague,
                language: AiLanguage::Vietnamese
            }
        );
        assert!(rw.take_job().is_none(), "taken once");
        assert!(rw.busy());
    }

    #[test]
    fn a_rewrite_replaces_only_the_text_it_was_asked_for_and_can_be_undone() {
        let (account, draft) = (AccountId::new(), DraftId::new());
        let mut rw = DraftRewrite::default();
        rw.offer(Some(&active(AiProviderKind::Gemini)));
        rw.choose("chao a", false);
        rw.answer(true, account, draft, "chao a");
        let job = rw.take_job().unwrap();
        assert_eq!(rw.settle(job.request + 1, "chao a", "Kính chào anh,"), RewriteSettle::Dropped, "another request");
        assert_eq!(rw.settle(job.request, "chao a", "Kính chào anh,"), RewriteSettle::Apply("Kính chào anh,".into()));
        assert_eq!(rw.settle(job.request, "chao a", "x"), RewriteSettle::Dropped, "a reply counts once");
        assert_eq!(rw.undo("Kính chào anh, sửa thêm"), None, "edited after the rewrite: no undo");

        rw.choose("chao a", false);
        rw.answer(true, account, draft, "chao a");
        let job = rw.take_job().unwrap();
        assert_eq!(rw.settle(job.request, "chao a", "Kính chào anh,"), RewriteSettle::Apply("Kính chào anh,".into()));
        assert_eq!(rw.undo("Kính chào anh,"), Some("chao a".into()));
        assert_eq!(rw.undo("chao a"), None, "undone once");

        rw.choose("chao a", false);
        rw.answer(true, account, draft, "chao a");
        let job = rw.take_job().unwrap();
        assert_eq!(rw.settle(job.request, "chao anh", "Kính chào anh,"), RewriteSettle::Kept, "typed meanwhile");
        assert_eq!(rw.note.as_ref().map(|(n, _)| n.as_str()), Some(REWRITE_EDITED));
    }

    #[test]
    fn a_cancelled_failed_or_stale_rewrite_never_applies() {
        let (account, draft) = (AccountId::new(), DraftId::new());
        let claude = active(AiProviderKind::Claude);
        let mut rw = DraftRewrite::default();
        rw.offer(Some(&claude));
        rw.choose("a", false);
        rw.answer(true, account, draft, "a");
        let job = rw.take_job().unwrap();
        rw.cancel();
        assert_eq!(rw.settle(job.request, "a", "b"), RewriteSettle::Dropped);

        rw.choose("a", false);
        rw.answer(true, account, draft, "a");
        let job = rw.take_job().unwrap();
        rw.fail(job.request, "lỗi mạng".into());
        assert_eq!(rw.note, Some(("lỗi mạng".into(), true)));
        assert!(!rw.busy());

        rw.choose("a", false);
        rw.answer(true, account, draft, "a");
        let job = rw.take_job().unwrap();
        rw.offer(Some(&active(AiProviderKind::OpenAi)));
        assert_eq!(rw.settle(job.request, "a", "b"), RewriteSettle::Dropped, "the provider changed");
        assert_eq!(rw.note.as_ref().map(|(n, _)| n.as_str()), Some(ai::STALE));
        rw.offer(None);
        assert!(!rw.offered(), "AI removed: no longer offered");
    }

    #[test]
    fn the_rewritten_text_is_split_from_the_quoted_history() {
        assert_eq!(rewritten_part("Kính gửi anh,\r\nCảm ơn.", ""), "Kính gửi anh,\nCảm ơn.");
        let history = "> Chào em\n> Hẹn mai";
        assert_eq!(rewritten_part("Dạ vâng.\r\n\r\n> Chào em\r\n> Hẹn mai", history), "Dạ vâng.");
        assert_eq!(rewritten_part("Dạ vâng.\r\n\r\n> Chào em\r\n> Hẹn mai sau", history), "Dạ vâng.", "by the quote");
    }
}
