//! The "add account" dialog (`+ Tài khoản`). Two ways to sign in, chosen with a segmented
//! toggle:
//! - **Mật khẩu / Mật khẩu ứng dụng**: IMAP/SMTP (Gmail, Outlook, any IMAP server) or Stalwart
//!   over JMAP with a password kept in the Windows Credential Manager;
//! - **OAuth 2.0 (PKCE)**: the provider's sign-in page opens in the system browser and answers
//!   on a loopback address; VietMail never sees the password. Gmail and Outlook / Microsoft 365
//!   fill in their endpoints and scopes; Stalwart and other servers take them by hand. The
//!   Client ID is the user's (or the organisation's) own desktop app registration.
//!
//! Gmail uses an app password when no Google desktop OAuth client is configured.

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use vietmail_core_types::{EmailAddress, ProviderKind};
use vietmail_host::{
    EndpointConfig, GoogleOAuthConfig, NewAccount, NewOAuthAccount, OAuthConfig, ServerConfig, TlsMode,
    import_google_oauth_file,
};
use zeroize::Zeroizing;

use crate::icons::Icon;
use crate::texts::google;
use crate::theme::Tone;
use crate::widgets::{self, Kind};

/// How long the host waits for the browser sign-in (`LOGIN_TIMEOUT` in `vietmail-host`).
pub const OAUTH_WAIT: Duration = Duration::from_secs(300);

/// Server presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Gmail,
    Outlook,
    Imap,
    Stalwart,
}

/// How the account signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    Password,
    OAuth,
}

/// A provider's public OAuth endpoints and the scopes mail access needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OAuthPreset {
    pub auth_endpoint: &'static str,
    pub token_endpoint: &'static str,
    pub scopes: &'static [&'static str],
}

impl Preset {
    const ALL: [Self; 4] = [Self::Gmail, Self::Outlook, Self::Imap, Self::Stalwart];

    const fn label(self, method: AuthMethod) -> &'static str {
        match (self, method) {
            (Self::Gmail, AuthMethod::Password) => "Gmail (mật khẩu ứng dụng)",
            (Self::Gmail, AuthMethod::OAuth) => "Gmail / Google Workspace",
            (Self::Outlook, _) => "Outlook / Microsoft 365",
            (Self::Imap, AuthMethod::Password) => "IMAP/SMTP khác (trường học, doanh nghiệp)",
            (Self::Imap, AuthMethod::OAuth) => "IMAP/SMTP khác (tùy chỉnh)",
            (Self::Stalwart, _) => "VietSoft Mail (Stalwart, JMAP)",
        }
    }

    /// The well-known OAuth set-up; `None`: the server's own endpoints are typed in.
    #[must_use]
    pub const fn oauth(self) -> Option<OAuthPreset> {
        match self {
            Self::Gmail => Some(OAuthPreset {
                auth_endpoint: "https://accounts.google.com/o/oauth2/v2/auth",
                token_endpoint: "https://oauth2.googleapis.com/token",
                scopes: &["https://mail.google.com/"],
            }),
            Self::Outlook => Some(OAuthPreset {
                auth_endpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
                token_endpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
                scopes: &[
                    "https://outlook.office.com/IMAP.AccessAsUser.All",
                    "https://outlook.office.com/SMTP.Send",
                    "offline_access",
                ],
            }),
            Self::Imap | Self::Stalwart => None,
        }
    }
}

/// Outlook with a password: what works today, said plainly (no Microsoft app is registered yet).
pub const OUTLOOK_PASSWORD_NOTE: &str = "Outlook.com, Hotmail và phần lớn tài khoản Microsoft 365 không còn cho ứng dụng \
     thư đăng nhập bằng mật khẩu, nên bản VietMail này chưa kết nối được. Tài khoản cơ quan đã được quản trị viên CNTT \
     bật IMAP và SMTP AUTH thì vẫn dùng mật khẩu được.";

/// Outlook with OAuth: the Client ID is for IT administrators; everyone else is told why it is
/// not there yet instead of being left with an empty field.
pub const OUTLOOK_OAUTH_NOTE: &str = "Đăng nhập Microsoft cần Client ID của ứng dụng do quản trị viên CNTT đăng ký trên \
     Microsoft Entra. Nếu bạn không có, bản VietMail này chưa đăng nhập Outlook được: VietMail sẽ có sẵn đăng nhập \
     Microsoft trong bản sau.";

/// What the dialog asks the window to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormAction {
    /// "Thêm tài khoản" or "Đăng nhập qua trình duyệt".
    Submit,
    /// Stop waiting for the browser sign-in.
    CancelSignIn,
    /// "Đăng nhập với Google" (the configured Google client).
    GoogleSignIn,
    OpenGoogleHelp(&'static str),
    /// "Nhập tệp Google OAuth JSON…": pick a `client_secret_….json`. No longer offered by the
    /// dialog (the Google client ships with VietMail); kept for embedders.
    ImportGoogleJson,
}

/// Whether a Google desktop OAuth client is set up for `data_dir` (a readable, valid
/// `google-oauth.json`, or the environment read through `read`).
#[must_use]
pub fn google_configured(data_dir: &Path, read: impl Fn(&str) -> Option<OsString>) -> bool {
    GoogleOAuthConfig::load_with(data_dir, read).is_ok_and(|config| config.is_some())
}

/// Whether a Google desktop OAuth client is available via env, `data_dir`, beside the executable,
/// or bundled at build time.
#[must_use]
pub fn google_configured_default(data_dir: &Path) -> bool {
    GoogleOAuthConfig::load(data_dir).is_ok_and(|config| config.is_some())
}

/// A validated account to add.
pub enum NewRequest {
    Password(NewAccount),
    OAuth(NewOAuthAccount),
}

/// The dialog's fields.
pub struct AccountForm {
    preset: Preset,
    method: AuthMethod,
    address: String,
    user: String,
    password: Zeroizing<String>,
    imap_host: String,
    imap_port: String,
    imap_tls: TlsMode,
    smtp_host: String,
    smtp_port: String,
    smtp_tls: TlsMode,
    jmap_url: String,
    client_id: String,
    client_secret: Zeroizing<String>,
    auth_endpoint: String,
    token_endpoint: String,
    /// Space-separated, as providers document them.
    scopes: String,
    pub error: Option<String>,
    /// A success note (the Google client file was imported).
    pub notice: Option<String>,
    pub busy: bool,
    /// When the browser sign-in started (`None`: not waiting for it).
    waiting_since: Option<Instant>,
    /// A Google desktop OAuth client is set up: "Đăng nhập bằng Google" is one click.
    google_ready: bool,
    /// Expand manual/other-provider fields (collapsed by default when 1-click Google is ready).
    show_manual: bool,
    advanced: bool,
    /// The browser sign-in is past the provider and the host is committing it: "Hủy" no longer
    /// applies (set by the window each frame).
    pub finishing: bool,
}

impl Default for AccountForm {
    fn default() -> Self {
        Self::new(false)
    }
}

impl AccountForm {
    /// An empty form on Gmail; `google_ready` when a Google client is set up
    /// ([`google_configured`]).
    #[must_use]
    pub fn new(google_ready: bool) -> Self {
        let mut form = Self {
            preset: Preset::Gmail,
            method: AuthMethod::Password,
            address: String::new(),
            user: String::new(),
            password: Zeroizing::new(String::new()),
            imap_host: String::new(),
            imap_port: String::new(),
            imap_tls: TlsMode::Tls,
            smtp_host: String::new(),
            smtp_port: String::new(),
            smtp_tls: TlsMode::Tls,
            jmap_url: String::new(),
            client_id: String::new(),
            client_secret: Zeroizing::new(String::new()),
            auth_endpoint: String::new(),
            token_endpoint: String::new(),
            scopes: String::new(),
            error: None,
            notice: None,
            busy: false,
            waiting_since: None,
            google_ready,
            show_manual: !google_ready,
            advanced: false,
            finishing: false,
        };
        form.apply_preset();
        form
    }

    /// The "Đăng nhập bằng Google" block is shown (Gmail is chosen).
    #[must_use]
    pub fn shows_google(&self) -> bool {
        self.preset == Preset::Gmail
    }

    /// "Đăng nhập bằng Google" needs no further set-up.
    #[must_use]
    pub const fn google_ready(&self) -> bool {
        self.google_ready
    }

    /// Imports a downloaded `client_secret_….json` into `data_dir`; on success the 1-click
    /// sign-in is enabled, otherwise the form says why.
    pub fn import_google_json(&mut self, data_dir: &Path, source: &Path) {
        match import_google_oauth_file(data_dir, source) {
            Ok(_) => {
                self.google_ready = true;
                self.show_manual = false;
                self.error = None;
                self.notice = Some(google::IMPORTED.to_owned());
            }
            Err(e) => {
                self.notice = None;
                self.error = Some(google::import_error(&e));
            }
        }
    }
}

/// An `https://host…` address without user info or fragment (the host checks it again).
fn https_url(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("https://") else { return false };
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@') && !raw.contains('#') && !raw.chars().any(char::is_whitespace)
}

impl AccountForm {
    /// Sets the server fields, and the OAuth endpoints and scopes, for the chosen preset. A
    /// typed Client ID is kept.
    pub fn set_preset(&mut self, preset: Preset) {
        self.preset = preset;
        self.apply_preset();
    }

    pub(crate) fn show_password_form(&mut self, preset: Preset) {
        self.show_manual = true;
        self.set_preset(preset);
        self.set_method(AuthMethod::Password);
    }

    pub(crate) fn gmail_password(&self) -> bool {
        self.preset == Preset::Gmail && self.method == AuthMethod::Password
    }

    /// Outlook.com / Microsoft 365 is picked: this build has no Microsoft app registered.
    pub(crate) fn outlook(&self) -> bool {
        self.preset == Preset::Outlook
    }

    pub fn set_method(&mut self, method: AuthMethod) {
        self.method = method;
    }

    #[must_use]
    pub const fn method(&self) -> AuthMethod {
        self.method
    }

    fn apply_preset(&mut self) {
        let (imap, smtp): ((&str, u16, TlsMode), (&str, u16, TlsMode)) = match self.preset {
            Preset::Gmail => (("imap.gmail.com", 993, TlsMode::Tls), ("smtp.gmail.com", 465, TlsMode::Tls)),
            Preset::Outlook => {
                (("outlook.office365.com", 993, TlsMode::Tls), ("smtp.office365.com", 587, TlsMode::Starttls))
            }
            Preset::Imap | Preset::Stalwart => (("", 993, TlsMode::Tls), ("", 465, TlsMode::Tls)),
        };
        self.imap_host = imap.0.into();
        self.imap_port = imap.1.to_string();
        self.imap_tls = imap.2;
        self.smtp_host = smtp.0.into();
        self.smtp_port = smtp.1.to_string();
        self.smtp_tls = smtp.2;
        let oauth = self.preset.oauth();
        self.auth_endpoint = oauth.map(|o| o.auth_endpoint.to_owned()).unwrap_or_default();
        self.token_endpoint = oauth.map(|o| o.token_endpoint.to_owned()).unwrap_or_default();
        self.scopes = oauth.map(|o| o.scopes.join(" ")).unwrap_or_default();
    }

    /// The browser sign-in started (the form waits, with "Hủy").
    pub fn start_waiting(&mut self, now: Instant) {
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.waiting_since = Some(now);
    }

    /// The add finished, failed or was cancelled: the form can be used again.
    pub fn stop_waiting(&mut self, error: Option<String>) {
        self.busy = false;
        self.waiting_since = None;
        self.finishing = false;
        self.error = error;
    }

    #[must_use]
    pub const fn waiting(&self) -> bool {
        self.waiting_since.is_some()
    }

    /// Whole seconds left before the host gives up on the browser.
    #[must_use]
    pub fn seconds_left(&self, now: Instant) -> Option<u64> {
        let since = self.waiting_since?;
        Some(OAUTH_WAIT.saturating_sub(now.saturating_duration_since(since)).as_secs())
    }

    /// The address and the server both sign-in methods share.
    fn server(&self) -> Result<(EmailAddress, ProviderKind, ServerConfig), String> {
        let address = self.address.trim();
        if !address.contains('@') {
            return Err("Nhập địa chỉ email.".into());
        }
        let user = if self.user.trim().is_empty() { address.to_owned() } else { self.user.trim().to_owned() };
        let port = |p: &str| p.trim().parse::<u16>().map_err(|_| "Cổng phải là số (vd. 993).".to_owned());
        let (provider, server) = match self.preset {
            Preset::Stalwart => {
                (ProviderKind::Stalwart, ServerConfig::Jmap { session_url: self.jmap_url.trim().to_owned(), user })
            }
            other => {
                let provider = match other {
                    Preset::Gmail => ProviderKind::Gmail,
                    Preset::Outlook => ProviderKind::Outlook,
                    _ => ProviderKind::GenericImap,
                };
                let imap = EndpointConfig {
                    host: self.imap_host.trim().to_owned(),
                    port: port(&self.imap_port)?,
                    tls: self.imap_tls,
                };
                let smtp = EndpointConfig {
                    host: self.smtp_host.trim().to_owned(),
                    port: port(&self.smtp_port)?,
                    tls: self.smtp_tls,
                };
                (provider, ServerConfig::Imap { imap, smtp, managesieve: None, user })
            }
        };
        server
            .validate(provider)
            .map_err(|_| "Thông tin máy chủ chưa hợp lệ (JMAP cần địa chỉ https://).".to_owned())?;
        Ok((EmailAddress::new(address), provider, server))
    }

    /// The account to add with a password, or what is missing.
    ///
    /// # Errors
    /// A sentence for the user.
    pub fn account(&self) -> Result<NewAccount, String> {
        let mut password = self.password.clone();
        if self.gmail_password() {
            password.retain(|c| !c.is_whitespace());
            if password.chars().count() != 16 {
                return Err(
                    "Nhập mật khẩu ứng dụng gồm 16 ký tự do Google tạo. Không dùng mật khẩu tài khoản Google.".into()
                );
            }
        } else if password.is_empty() {
            return Err("Nhập mật khẩu.".into());
        }
        let (address, provider, server) = self.server()?;
        Ok(NewAccount { address, provider, server, password })
    }

    /// The account to sign in with OAuth 2.0 (PKCE), or what is missing.
    ///
    /// # Errors
    /// A sentence for the user.
    pub fn oauth_account(&self) -> Result<NewOAuthAccount, String> {
        let client_id = self.client_id.trim();
        if client_id.is_empty() {
            return Err("Nhập Client ID của ứng dụng đã đăng ký với nhà cung cấp (loại ứng dụng máy tính).".into());
        }
        if !https_url(self.auth_endpoint.trim()) || !https_url(self.token_endpoint.trim()) {
            return Err("Địa chỉ cấp quyền và địa chỉ lấy token phải là https://.".into());
        }
        let scopes: Vec<String> = self.scopes.split_whitespace().map(str::to_owned).collect();
        if scopes.is_empty() {
            return Err("Nhập ít nhất một phạm vi truy cập (scope).".into());
        }
        let (address, provider, server) = self.server()?;
        let secret = self.client_secret.trim();
        Ok(NewOAuthAccount {
            address,
            provider,
            server,
            oauth: OAuthConfig {
                client_id: client_id.to_owned(),
                auth_endpoint: self.auth_endpoint.trim().to_owned(),
                token_endpoint: self.token_endpoint.trim().to_owned(),
                scopes,
                redirect_port: None,
            },
            client_secret: (!secret.is_empty()).then(|| Zeroizing::new(secret.to_owned())),
        })
    }

    /// The account to add with the chosen sign-in method.
    ///
    /// # Errors
    /// A sentence for the user.
    pub fn request(&self) -> Result<NewRequest, String> {
        match self.method {
            AuthMethod::Password => self.account().map(NewRequest::Password),
            AuthMethod::OAuth => self.oauth_account().map(NewRequest::OAuth),
        }
    }

    /// Draws the dialog; what the user asked for, if anything.
    pub fn show(&mut self, ctx: &eframe::egui::Context, open: &mut bool) -> Option<FormAction> {
        use eframe::egui;
        let mut action = None;
        // Never wider or taller than the window at any supported size or DPI scaling.
        let screen = ctx.content_rect();
        let width = (screen.width() - 24.0).clamp(280.0, 520.0);
        let height = (screen.height() - 48.0).max(220.0);
        egui::Window::new("Thêm tài khoản")
            .open(open)
            .resizable(false)
            .collapsible(false)
            .constrain_to(screen.shrink(8.0))
            .default_width(width)
            .max_width(width)
            .max_height(height)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                    action = ui.add_enabled_ui(!self.busy, |ui| self.fields(ui)).inner;
                    action = self.footer(ui).or(action);
                });
            });
        if self.waiting() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        action
    }

    fn google_block(&self, ui: &mut eframe::egui::Ui) -> Option<FormAction> {
        use eframe::egui::RichText;
        let mut action = None;
        if self.google_ready {
            widgets::banner(ui, Tone::Info, Some(Icon::Globe), |ui| {
                ui.label(RichText::new("Đăng nhập nhanh bằng tài khoản Google").strong());
                ui.label(RichText::new(google::READY).small());
                ui.add_space(6.0);
                let label = if self.error.is_some() { google::RETRY } else { google::SIGN_IN };
                if widgets::button(ui, Kind::Primary, Some(Icon::ExternalLink), label, 36.0).clicked() {
                    action = Some(FormAction::GoogleSignIn);
                }
            });
        }
        action
    }

    fn fields(&mut self, ui: &mut eframe::egui::Ui) -> Option<FormAction> {
        use eframe::egui::{self, RichText, TextEdit};
        let mut action = self.google_block(ui);
        if self.google_ready {
            ui.add_space(8.0);
            let label = if self.show_manual {
                "Ẩn tùy chọn khác"
            } else {
                "Dùng mật khẩu ứng dụng hoặc tài khoản khác"
            };
            if widgets::button(ui, Kind::Secondary, Some(Icon::Settings), label, 28.0).clicked() {
                self.show_manual = !self.show_manual;
            }
            if !self.show_manual {
                return action;
            }
            ui.separator();
        }
        if self.gmail_password() {
            ui.checkbox(&mut self.advanced, "Nâng cao");
        }
        if !self.gmail_password() || self.advanced {
            let mut method = self.method;
            widgets::segmented(
                ui,
                &mut method,
                &[(AuthMethod::Password, "Mật khẩu / Mật khẩu ứng dụng"), (AuthMethod::OAuth, "OAuth 2.0 (PKCE)")],
            );
            self.method = method;
            ui.add_space(6.0);
            let before = self.preset;
            egui::ComboBox::from_label("Loại").selected_text(self.preset.label(self.method)).show_ui(ui, |ui| {
                for p in Preset::ALL {
                    ui.selectable_value(&mut self.preset, p, p.label(self.method));
                }
            });
            if before != self.preset {
                self.apply_preset();
                self.password = Zeroizing::new(String::new());
                self.user.clear();
                self.error = None;
                self.advanced = false;
            }
        }
        let gmail = self.gmail_password();
        if gmail {
            ui.add_space(6.0);
            for (label, url) in [
                ("1. Bật xác minh hai bước", "https://myaccount.google.com/signinoptions/two-step-verification"),
                ("2. Tạo mật khẩu ứng dụng", "https://myaccount.google.com/apppasswords"),
            ] {
                if widgets::button(ui, Kind::Secondary, Some(Icon::ExternalLink), label, 28.0).clicked() {
                    action = Some(FormAction::OpenGoogleHelp(url));
                }
            }
            ui.label("3. Nhập địa chỉ Gmail và dán mật khẩu ứng dụng 16 ký tự bên dưới.");
            ui.label(RichText::new("Nếu không thấy mục tạo mật khẩu, tài khoản cơ quan hoặc trường học có thể bị quản trị viên giới hạn.").small().weak());
        }
        let field = (ui.available_width() - 130.0).clamp(180.0, 360.0);
        egui::Grid::new("account-fields").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Email");
            ui.add(TextEdit::singleline(&mut self.address).hint_text("ban@gmail.com").desired_width(field));
            ui.end_row();
            if !gmail || self.advanced {
                ui.label("Tên đăng nhập");
                ui.add(TextEdit::singleline(&mut self.user).hint_text("mặc định là email").desired_width(field));
                ui.end_row();
            }
            match self.method {
                AuthMethod::Password => {
                    ui.label(if gmail { "Mật khẩu ứng dụng" } else { "Mật khẩu" });
                    ui.add(TextEdit::singleline(&mut *self.password).password(true).desired_width(field));
                    ui.end_row();
                }
                AuthMethod::OAuth => {
                    ui.label("Client ID");
                    ui.add(
                        TextEdit::singleline(&mut self.client_id)
                            .hint_text("mã ứng dụng (Google Cloud / Microsoft Entra)")
                            .desired_width(field),
                    );
                    ui.end_row();
                    ui.label("Client secret");
                    ui.add(
                        TextEdit::singleline(&mut *self.client_secret)
                            .password(true)
                            .hint_text("chỉ khi nhà cung cấp yêu cầu")
                            .desired_width(field),
                    );
                    ui.end_row();
                    for (label, value, hint) in [
                        ("Địa chỉ cấp quyền", &mut self.auth_endpoint, "https://…/authorize"),
                        ("Địa chỉ lấy token", &mut self.token_endpoint, "https://…/token"),
                        ("Phạm vi (scope)", &mut self.scopes, "cách nhau bằng dấu cách"),
                    ] {
                        ui.label(label);
                        ui.add(TextEdit::singleline(value).hint_text(hint).desired_width(field));
                        ui.end_row();
                    }
                }
            }
            if gmail && !self.advanced {
                return;
            }
            if self.preset == Preset::Stalwart {
                ui.label("JMAP URL");
                ui.add(
                    TextEdit::singleline(&mut self.jmap_url)
                        .hint_text("https://mail.vietsoft.vn/.well-known/jmap")
                        .desired_width(field),
                );
                ui.end_row();
            } else {
                let host_width = (field - 200.0).max(110.0);
                for (label, host, port, tls) in [
                    ("IMAP", &mut self.imap_host, &mut self.imap_port, &mut self.imap_tls),
                    ("SMTP", &mut self.smtp_host, &mut self.smtp_port, &mut self.smtp_tls),
                ] {
                    ui.label(label);
                    ui.horizontal_wrapped(|ui| {
                        ui.add(TextEdit::singleline(host).desired_width(host_width));
                        ui.add(TextEdit::singleline(port).desired_width(44.0));
                        ui.radio_value(tls, TlsMode::Tls, "TLS");
                        ui.radio_value(tls, TlsMode::Starttls, "STARTTLS");
                    });
                    ui.end_row();
                }
            }
        });
        let note = match (self.method, self.preset) {
            (AuthMethod::Password, Preset::Outlook) => Some(OUTLOOK_PASSWORD_NOTE),
            (AuthMethod::OAuth, Preset::Outlook) => Some(OUTLOOK_OAUTH_NOTE),
            (AuthMethod::OAuth, Preset::Imap | Preset::Stalwart) => {
                Some("Nhập địa chỉ cấp quyền, lấy token và phạm vi do quản trị máy chủ thư cung cấp.")
            }
            (AuthMethod::OAuth, _) => Some(
                "Đăng ký ứng dụng loại máy tính (Desktop / Public client) với chuyển hướng http://127.0.0.1. \
                 VietMail mở trang đăng nhập trên trình duyệt; mật khẩu không đi qua VietMail.",
            ),
            _ => None,
        };
        if let Some(note) = note {
            ui.add(egui::Label::new(egui::RichText::new(note).small()).wrap());
        }
        action
    }

    fn footer(&mut self, ui: &mut eframe::egui::Ui) -> Option<FormAction> {
        let mut action = None;
        if let Some(e) = &self.error {
            widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| ui.label(e));
        }
        if let Some(note) = &self.notice {
            widgets::banner(ui, Tone::Ok, Some(Icon::Check), |ui| ui.label(note));
        }
        if self.finishing {
            widgets::banner(ui, Tone::Info, Some(Icon::Globe), |ui| ui.label(google::FINISHING));
        } else if let Some(left) = self.seconds_left(Instant::now()) {
            widgets::banner(ui, Tone::Info, Some(Icon::Globe), |ui| {
                ui.label("Đang chờ bạn đăng nhập trên trình duyệt…");
                ui.label(
                    eframe::egui::RichText::new(format!(
                        "Cửa sổ này vẫn dùng được. Hết hạn sau {}:{:02}.",
                        left / 60,
                        left % 60
                    ))
                    .small(),
                );
            });
        }
        ui.horizontal_wrapped(|ui| {
            if self.show_manual {
                let (icon, text) = match self.method {
                    AuthMethod::Password if self.gmail_password() => (Icon::Plus, "Đăng nhập"),
                    AuthMethod::Password => (Icon::Plus, "Thêm tài khoản"),
                    AuthMethod::OAuth => (Icon::ExternalLink, "Đăng nhập qua trình duyệt"),
                };
                let submit =
                    ui.add_enabled_ui(!self.busy, |ui| widgets::button(ui, Kind::Primary, Some(icon), text, 34.0));
                if submit.inner.clicked() {
                    action = Some(FormAction::Submit);
                }
            }
            if self.busy {
                ui.spinner();
                if self.waiting() && !self.finishing {
                    if widgets::button(ui, Kind::Secondary, Some(Icon::Close), "Hủy", 34.0).clicked() {
                        action = Some(FormAction::CancelSignIn);
                    }
                } else {
                    ui.label("Đang kết nối…");
                }
            }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oauth_form(preset: Preset) -> AccountForm {
        let mut form = AccountForm::default();
        form.set_method(AuthMethod::OAuth);
        form.set_preset(preset);
        form.address = "an@vietsoft.vn".into();
        form.client_id = " client-123 ".into();
        form
    }

    #[test]
    fn presets_fill_in_the_providers_oauth_endpoints_and_scopes() {
        let gmail = oauth_form(Preset::Gmail).oauth_account().unwrap();
        assert_eq!(gmail.provider, ProviderKind::Gmail);
        assert_eq!(gmail.oauth.client_id, "client-123");
        assert_eq!(gmail.oauth.auth_endpoint, "https://accounts.google.com/o/oauth2/v2/auth");
        assert_eq!(gmail.oauth.token_endpoint, "https://oauth2.googleapis.com/token");
        assert_eq!(gmail.oauth.scopes, ["https://mail.google.com/"]);
        assert!(gmail.client_secret.is_none());
        assert!(matches!(&gmail.server, ServerConfig::Imap { imap, .. } if imap.host == "imap.gmail.com"));

        let outlook = oauth_form(Preset::Outlook).oauth_account().unwrap();
        assert_eq!(outlook.provider, ProviderKind::Outlook);
        assert!(outlook.oauth.auth_endpoint.starts_with("https://login.microsoftonline.com/"));
        assert!(outlook.oauth.scopes.iter().any(|s| s == "offline_access"));
        assert!(matches!(&outlook.server, ServerConfig::Imap { smtp, .. } if smtp.tls == TlsMode::Starttls));
    }

    #[test]
    fn a_custom_server_needs_its_own_endpoints_and_scopes() {
        let mut form = oauth_form(Preset::Stalwart);
        form.jmap_url = "https://mail.vietsoft.vn/.well-known/jmap".into();
        assert!(form.auth_endpoint.is_empty() && form.scopes.is_empty());
        assert!(form.oauth_account().err().unwrap().contains("https://"));
        form.auth_endpoint = "https://mail.vietsoft.vn/authorize/code".into();
        form.token_endpoint = "https://mail.vietsoft.vn/auth/token".into();
        assert!(form.oauth_account().err().unwrap().contains("scope"));
        form.scopes = "  openid   offline_access ".into();
        form.client_secret = Zeroizing::new(" s3cret ".into());
        let new = form.oauth_account().unwrap();
        assert_eq!(new.provider, ProviderKind::Stalwart);
        assert_eq!(new.oauth.scopes, ["openid", "offline_access"]);
        assert_eq!(new.client_secret.as_deref().map(String::as_str), Some("s3cret"));
    }

    #[test]
    fn oauth_validation_says_what_is_missing() {
        let mut form = oauth_form(Preset::Gmail);
        form.client_id.clear();
        assert!(form.oauth_account().err().unwrap().contains("Client ID"));
        form.client_id = "id".into();
        form.address = "khong-co-a-cong".into();
        assert_eq!(form.oauth_account().err().unwrap(), "Nhập địa chỉ email.");
        form.address = "an@gmail.com".into();
        for bad in
            ["http://accounts.google.com/auth", "https://", "https://user@evil.example/auth", "https://a.b/x#frag"]
        {
            form.auth_endpoint = bad.into();
            assert!(form.oauth_account().is_err(), "{bad}");
        }
    }

    #[test]
    fn gmail_password_accepts_grouped_input_and_preserves_other_providers() {
        let mut form = AccountForm::new(false);
        assert!(form.show_manual && form.gmail_password() && !form.advanced);
        form.address = "user@gmail.com".into();
        for input in ["abcd efgh ijkl mnop", "abcdefghijklmnop"] {
            form.password = Zeroizing::new(input.into());
            let account = form.account().unwrap();
            assert!(account.password.as_str() == "abcdefghijklmnop");
            assert!(form.password.as_str() == input);
        }
        form.password = Zeroizing::new("abc def".into());
        assert!(form.account().err().unwrap().contains("16"));
        form.set_preset(Preset::Outlook);
        assert!(form.account().unwrap().password.as_str() == "abc def");
    }

    #[test]
    fn the_method_toggle_picks_what_is_validated() {
        let mut form = oauth_form(Preset::Gmail);
        assert!(matches!(form.request(), Ok(NewRequest::OAuth(_))));
        form.set_method(AuthMethod::Password);
        assert!(form.request().err().unwrap().contains("mật khẩu"), "OAuth fields do not stand in for a password");
        form.password = Zeroizing::new("abcd efgh ijkl mnop".into());
        assert!(matches!(form.request(), Ok(NewRequest::Password(_))));
    }

    #[test]
    fn outlook_is_recognised_whatever_the_sign_in_method() {
        let mut form = AccountForm::new(false);
        assert!(!form.outlook());
        form.set_preset(Preset::Outlook);
        assert!(form.outlook());
        form.set_method(AuthMethod::OAuth);
        assert!(form.outlook());
        assert!(OUTLOOK_OAUTH_NOTE.contains("quản trị viên"));
    }

    #[test]
    fn changing_the_preset_keeps_the_client_id() {
        let mut form = oauth_form(Preset::Gmail);
        form.set_preset(Preset::Outlook);
        assert_eq!(form.client_id.trim(), "client-123");
        assert_eq!(form.preset.oauth().unwrap().token_endpoint, form.token_endpoint);
    }

    const CONSOLE_JSON: &str = r#"{"installed":{"client_id":"123-abc.apps.googleusercontent.com","client_secret":"GOCSPX-x","auth_uri":"https://accounts.google.com/o/oauth2/auth","token_uri":"https://oauth2.googleapis.com/token","redirect_uris":["http://localhost"]}}"#;

    /// multi-account › 1-click Google: the block shows for Gmail, ready or asking for the file.
    #[test]
    fn the_google_block_follows_the_preset_and_the_client_set_up() {
        let dir = tempfile::tempdir().unwrap();
        let no_env = |_: &str| None;
        assert!(!google_configured(dir.path(), no_env));
        let form = AccountForm::new(google_configured(dir.path(), no_env));
        assert!(form.shows_google() && !form.google_ready(), "Gmail is the default preset");
        let mut form = AccountForm::new(true);
        assert!(form.shows_google() && form.google_ready());
        for other in [Preset::Outlook, Preset::Imap, Preset::Stalwart] {
            form.set_preset(other);
            assert!(!form.shows_google(), "{other:?}");
        }
        form.set_preset(Preset::Gmail);
        form.set_method(AuthMethod::OAuth);
        assert!(form.shows_google(), "the manual OAuth path keeps the 1-click block above it");

        let env = |key: &str| (key == vietmail_host::GOOGLE_CLIENT_ID_VAR).then(|| "env-id".into());
        assert!(google_configured(dir.path(), env));
        std::fs::write(dir.path().join(vietmail_host::GOOGLE_OAUTH_FILE), "{ broken").unwrap();
        assert!(!google_configured(dir.path(), no_env), "an unusable file asks for a new one");
        std::fs::write(dir.path().join(vietmail_host::GOOGLE_OAUTH_FILE), CONSOLE_JSON).unwrap();
        assert!(google_configured(dir.path(), no_env));
    }

    /// multi-account › 1-click Google: importing the Console file enables the 1-click button; a
    /// bad file says why and changes nothing.
    #[test]
    fn importing_the_google_client_file_enables_one_click_sign_in() {
        let downloads = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let no_env = |_: &str| None;
        let mut form = AccountForm::new(false);

        let bad = downloads.path().join("web-client.json");
        std::fs::write(&bad, r#"{"web":{"client_id":"w","client_secret":"s"}}"#).unwrap();
        form.import_google_json(data.path(), &bad);
        assert!(!form.google_ready() && form.notice.is_none());
        assert!(form.error.as_deref().unwrap().contains("Desktop app"));
        assert!(!google_configured(data.path(), no_env));

        form.import_google_json(data.path(), &downloads.path().join("missing.json"));
        assert!(form.error.as_deref().unwrap().starts_with("Không nhập được tệp Google OAuth"));

        let good = downloads.path().join("client_secret_123-abc.apps.googleusercontent.com.json");
        std::fs::write(&good, CONSOLE_JSON).unwrap();
        form.import_google_json(data.path(), &good);
        assert!(form.google_ready() && form.error.is_none());
        assert_eq!(form.notice.as_deref(), Some(google::IMPORTED));
        assert!(google_configured(data.path(), no_env));
        form.start_waiting(Instant::now());
        assert!(form.notice.is_none(), "the sign-in replaces the note");
    }

    #[test]
    fn waiting_for_the_browser_counts_down_and_can_stop() {
        let mut form = oauth_form(Preset::Gmail);
        let start = Instant::now();
        form.start_waiting(start);
        assert!(form.busy && form.waiting());
        assert_eq!(form.seconds_left(start), Some(300));
        assert_eq!(form.seconds_left(start + Duration::from_secs(61)), Some(239));
        assert_eq!(form.seconds_left(start + Duration::from_secs(900)), Some(0));
        form.finishing = true;
        form.stop_waiting(Some("Đã hủy.".into()));
        assert!(!form.busy && !form.waiting() && !form.finishing, "a settled sign-in is not finishing");
        assert_eq!(form.seconds_left(start), None);
        assert_eq!(form.error.as_deref(), Some("Đã hủy."));
    }
}
