//! The "add account" dialog: IMAP/SMTP with a password or app password (Gmail, Outlook, any
//! IMAP server) or Stalwart over JMAP. OAuth sign-in is not offered (no client ids yet).

use vietmail_core_types::{EmailAddress, ProviderKind};
use vietmail_host::{EndpointConfig, NewAccount, ServerConfig, TlsMode};
use zeroize::Zeroizing;

/// Server presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Gmail,
    Outlook,
    Imap,
    Stalwart,
}

impl Preset {
    const ALL: [Self; 4] = [Self::Gmail, Self::Outlook, Self::Imap, Self::Stalwart];

    const fn label(self) -> &'static str {
        match self {
            Self::Gmail => "Gmail (mật khẩu ứng dụng)",
            Self::Outlook => "Outlook / Microsoft 365",
            Self::Imap => "IMAP/SMTP khác (trường học, doanh nghiệp)",
            Self::Stalwart => "VietSoft Mail (Stalwart, JMAP)",
        }
    }
}

/// The dialog's fields.
pub struct AccountForm {
    preset: Preset,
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
    pub error: Option<String>,
    pub busy: bool,
}

impl Default for AccountForm {
    fn default() -> Self {
        let mut form = Self {
            preset: Preset::Gmail,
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
            error: None,
            busy: false,
        };
        form.apply_preset();
        form
    }
}

impl AccountForm {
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
    }

    /// The account to add, or what is missing.
    ///
    /// # Errors
    /// A sentence for the user.
    pub fn account(&self) -> Result<NewAccount, String> {
        let address = self.address.trim();
        if !address.contains('@') {
            return Err("Nhập địa chỉ email.".into());
        }
        if self.password.is_empty() {
            return Err("Nhập mật khẩu (Gmail: mật khẩu ứng dụng 16 ký tự).".into());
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
        Ok(NewAccount {
            address: EmailAddress::new(address),
            provider,
            server,
            password: Zeroizing::new(self.password.as_str().to_owned()),
        })
    }

    /// Draws the dialog; `true` when the user pressed "Thêm".
    pub fn show(&mut self, ctx: &eframe::egui::Context, open: &mut bool) -> bool {
        use eframe::egui::{self, TextEdit};
        let mut submit = false;
        egui::Window::new("Thêm tài khoản").open(open).resizable(false).collapsible(false).show(ctx, |ui| {
            let before = self.preset;
            egui::ComboBox::from_label("Loại").selected_text(self.preset.label()).show_ui(ui, |ui| {
                for p in Preset::ALL {
                    ui.selectable_value(&mut self.preset, p, p.label());
                }
            });
            if before != self.preset {
                self.apply_preset();
            }
            egui::Grid::new("account-fields").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("Email");
                ui.add(TextEdit::singleline(&mut self.address).hint_text("ban@gmail.com"));
                ui.end_row();
                ui.label("Tên đăng nhập");
                ui.add(TextEdit::singleline(&mut self.user).hint_text("mặc định là email"));
                ui.end_row();
                ui.label("Mật khẩu");
                ui.add(TextEdit::singleline(&mut *self.password).password(true));
                ui.end_row();
                if self.preset == Preset::Stalwart {
                    ui.label("JMAP URL");
                    ui.add(
                        TextEdit::singleline(&mut self.jmap_url).hint_text("https://mail.vietsoft.vn/.well-known/jmap"),
                    );
                    ui.end_row();
                } else {
                    for (label, host, port, tls) in [
                        ("IMAP", &mut self.imap_host, &mut self.imap_port, &mut self.imap_tls),
                        ("SMTP", &mut self.smtp_host, &mut self.smtp_port, &mut self.smtp_tls),
                    ] {
                        ui.label(label);
                        ui.horizontal(|ui| {
                            ui.add(TextEdit::singleline(host).desired_width(190.0));
                            ui.add(TextEdit::singleline(port).desired_width(48.0));
                            ui.radio_value(tls, TlsMode::Tls, "TLS");
                            ui.radio_value(tls, TlsMode::Starttls, "STARTTLS");
                        });
                        ui.end_row();
                    }
                }
            });
            if self.preset == Preset::Gmail {
                ui.small("Gmail: bật xác minh 2 bước rồi tạo mật khẩu ứng dụng tại myaccount.google.com/apppasswords.");
            }
            if self.preset == Preset::Outlook {
                ui.small("Outlook.com / Microsoft 365 có thể đã tắt đăng nhập bằng mật khẩu (cần OAuth, chưa hỗ trợ).");
            }
            if let Some(e) = &self.error {
                crate::widgets::banner(ui, crate::theme::Tone::Bad, Some(crate::icons::Icon::Alert), |ui| ui.label(e));
            }
            ui.horizontal(|ui| {
                let add = ui.add_enabled_ui(!self.busy, |ui| {
                    crate::widgets::button(
                        ui,
                        crate::widgets::Kind::Primary,
                        Some(crate::icons::Icon::Plus),
                        "Thêm tài khoản",
                        34.0,
                    )
                });
                if add.inner.clicked() {
                    submit = true;
                }
                if self.busy {
                    ui.spinner();
                    ui.label("Đang kết nối…");
                }
            });
        });
        submit
    }
}
