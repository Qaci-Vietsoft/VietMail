//! The settings window of one account: filter rules, signatures, security (organisation domains,
//! S/MIME certificate, OpenPGP public keys) and the account itself (shared mailboxes, sign-in
//! again, removal).
//!
//! Like the compose window it edits copies and hands whole values back to the engine
//! ([`Command::SaveRules`], [`Command::SetSignatures`], [`Command::SetSecurityPolicy`]), which
//! validates them.

use vietmail_core_types::{AccountId, EmailAddress, MailboxId, RuleId, UtcTimestamp};
use vietmail_engine::{SecurityPolicy, SignatureBlock, Signatures};
use vietmail_model::{Action, Condition, MatchMode, Rule, RuleField, TextOp};

/// The tabs of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Rules,
    Signatures,
    Security,
    Account,
}

/// What the user asked of the settings window this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsIntent {
    SaveRules(Vec<Rule>),
    SaveSignatures(Signatures),
    SavePolicy(SecurityPolicy),
    /// Pick a `.pfx` / `.p12` file and import it with this password.
    ImportPkcs12 { password: String },
    /// Pick an armoured OpenPGP public key file.
    ImportPublicKey,
    ConfirmFingerprint(String),
    RefreshShared,
    ResumeAccount,
    RemoveAccount { purge: bool },
}

/// The open settings window.
pub struct Settings {
    pub account: AccountId,
    pub address: String,
    pub tab: Tab,
    /// `None` until the engine answered.
    pub rules: Option<Vec<Rule>>,
    pub signatures: Option<(String, String)>,
    pub policy: Option<(String, String)>,
    pfx_password: String,
    fingerprint: String,
    purge: bool,
    pub note: Option<(String, bool)>,
    pub busy: bool,
}

impl Settings {
    #[must_use]
    pub fn new(account: AccountId, address: String) -> Self {
        Self {
            account,
            address,
            tab: Tab::Rules,
            rules: None,
            signatures: None,
            policy: None,
            pfx_password: String::new(),
            fingerprint: String::new(),
            purge: false,
            note: None,
            busy: false,
        }
    }

    pub fn set_signatures(&mut self, s: &Signatures) {
        let text = |b: &Option<SignatureBlock>| b.as_ref().map(|b| b.text.clone()).unwrap_or_default();
        self.signatures = Some((text(&s.new_message), text(&s.reply_forward)));
    }

    pub fn set_policy(&mut self, p: &SecurityPolicy) {
        self.policy = Some((p.organization_domains.join(", "), p.authserv_id.clone().unwrap_or_default()));
    }

    /// Draws the window. `folders` are the account's folders the rules may move mail to.
    pub fn show(
        &mut self,
        ctx: &eframe::egui::Context,
        open: &mut bool,
        folders: &[(MailboxId, String)],
        now: UtcTimestamp,
    ) -> Option<SettingsIntent> {
        use eframe::egui::{self, RichText};
        let mut intent = None;
        egui::Window::new(format!("Cài đặt — {}", self.address)).open(open).default_size([640.0, 480.0]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Rules, "Bộ lọc");
                ui.selectable_value(&mut self.tab, Tab::Signatures, "Chữ ký");
                ui.selectable_value(&mut self.tab, Tab::Security, "Bảo mật");
                ui.selectable_value(&mut self.tab, Tab::Account, "Tài khoản");
            });
            ui.separator();
            egui::ScrollArea::vertical().max_height(ui.available_height() - 40.0).show(ui, |ui| match self.tab {
                Tab::Rules => intent = self.rules_tab(ui, folders, now),
                Tab::Signatures => intent = self.signatures_tab(ui),
                Tab::Security => intent = self.security_tab(ui),
                Tab::Account => intent = self.account_tab(ui),
            });
            if let Some((note, error)) = &self.note {
                let color = if *error { egui::Color32::from_rgb(190, 40, 40) } else { egui::Color32::from_rgb(30, 120, 60) };
                ui.label(RichText::new(note).color(color));
            }
            if self.busy {
                ui.spinner();
            }
        });
        if intent.is_some() {
            self.note = None;
        }
        intent
    }

    fn rules_tab(&mut self, ui: &mut eframe::egui::Ui, folders: &[(MailboxId, String)], now: UtcTimestamp) -> Option<SettingsIntent> {
        use eframe::egui::{self, RichText};
        let Some(rules) = &mut self.rules else {
            ui.spinner();
            return None;
        };
        let mut intent = None;
        ui.label(
            RichText::new("Bộ lọc chạy trên máy chủ khi máy chủ hỗ trợ Sieve; nếu không, chạy trên máy này với thư mới đến Hộp thư đến.")
                .weak(),
        );
        let mut remove = None;
        for (i, rule) in rules.iter_mut().enumerate() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.checkbox(&mut rule.enabled, "");
                    ui.text_edit_singleline(&mut rule.name);
                    egui::ComboBox::from_id_salt(("mode", i))
                        .selected_text(if rule.match_mode == MatchMode::All { "khớp mọi điều kiện" } else { "khớp một điều kiện" })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut rule.match_mode, MatchMode::All, "khớp mọi điều kiện");
                            ui.selectable_value(&mut rule.match_mode, MatchMode::Any, "khớp một điều kiện");
                        });
                    if ui.small_button("🗑").on_hover_text("Xóa bộ lọc").clicked() {
                        remove = Some(i);
                    }
                });
                condition_rows(ui, i, &mut rule.conditions);
                action_rows(ui, i, &mut rule.actions, folders);
            });
        }
        if let Some(i) = remove {
            rules.remove(i);
        }
        ui.horizontal(|ui| {
            if ui.button("+ Bộ lọc mới").clicked() {
                rules.push(Rule {
                    id: RuleId::new(),
                    name: format!("Bộ lọc {}", rules.len() + 1),
                    enabled: true,
                    created_at: now,
                    match_mode: MatchMode::All,
                    conditions: vec![Condition { field: RuleField::From, op: TextOp::Contains, value: String::new() }],
                    actions: vec![Action::MarkRead],
                });
            }
            if ui.button(RichText::new("Lưu bộ lọc").strong()).clicked() {
                intent = Some(SettingsIntent::SaveRules(rules.clone()));
            }
        });
        intent
    }

    fn signatures_tab(&mut self, ui: &mut eframe::egui::Ui) -> Option<SettingsIntent> {
        use eframe::egui::{RichText, TextEdit};
        let Some((new_message, reply)) = &mut self.signatures else {
            ui.spinner();
            return None;
        };
        ui.label("Chữ ký cho thư mới (đồng bộ lên máy chủ nếu hỗ trợ):");
        ui.add(TextEdit::multiline(new_message).desired_rows(4).desired_width(f32::INFINITY));
        ui.label("Chữ ký khi trả lời / chuyển tiếp:");
        ui.add(TextEdit::multiline(reply).desired_rows(3).desired_width(f32::INFINITY));
        if ui.button(RichText::new("Lưu chữ ký").strong()).clicked() {
            let block = |t: &str| (!t.trim().is_empty()).then(|| SignatureBlock { text: t.to_owned(), html: String::new() });
            return Some(SettingsIntent::SaveSignatures(Signatures { new_message: block(new_message), reply_forward: block(reply) }));
        }
        None
    }

    fn security_tab(&mut self, ui: &mut eframe::egui::Ui) -> Option<SettingsIntent> {
        use eframe::egui::{RichText, TextEdit};
        let mut intent = None;
        ui.label(RichText::new("Tổ chức").strong());
        match &mut self.policy {
            None => {
                ui.spinner();
            }
            Some((domains, authserv)) => {
                ui.label("Tên miền nội bộ (thư từ ngoài các miền này được gắn nhãn \"bên ngoài\"):");
                ui.add(TextEdit::singleline(domains).hint_text("vietsoft.vn, chinhanh.vietsoft.vn").desired_width(f32::INFINITY));
                ui.label("Máy chủ xác thực tin cậy (authserv-id trong Authentication-Results):");
                ui.add(TextEdit::singleline(authserv).hint_text("mx.vietsoft.vn").desired_width(f32::INFINITY));
                if ui.button("Lưu chính sách").clicked() {
                    let organization_domains =
                        domains.split([',', ';', ' ']).map(str::trim).filter(|d| !d.is_empty()).map(str::to_lowercase).collect();
                    let authserv_id = Some(authserv.trim().to_owned()).filter(|a| !a.is_empty());
                    intent = Some(SettingsIntent::SavePolicy(SecurityPolicy { organization_domains, authserv_id }));
                }
            }
        }
        ui.separator();
        ui.label(RichText::new("Chứng thư S/MIME").strong());
        ui.horizontal(|ui| {
            ui.label("Mật khẩu tệp .pfx:");
            ui.add(TextEdit::singleline(&mut self.pfx_password).password(true).desired_width(160.0));
            if ui.button("Nhập tệp .pfx / .p12…").clicked() {
                intent = Some(SettingsIntent::ImportPkcs12 { password: std::mem::take(&mut self.pfx_password) });
            }
        });
        ui.label(RichText::new("Khóa riêng được đưa vào kho chứng thư của Windows, không lưu trong VietMail.").weak());
        ui.separator();
        ui.label(RichText::new("OpenPGP").strong());
        if ui.button("Nhập khóa công khai của người nhận…").clicked() {
            intent = Some(SettingsIntent::ImportPublicKey);
        }
        ui.horizontal(|ui| {
            ui.label("Xác nhận dấu vân tay:");
            ui.add(TextEdit::singleline(&mut self.fingerprint).hint_text("40 ký tự hex, đã đối chiếu trực tiếp").desired_width(300.0));
            if ui.button("Xác nhận").clicked() && !self.fingerprint.trim().is_empty() {
                intent = Some(SettingsIntent::ConfirmFingerprint(self.fingerprint.trim().replace(' ', "")));
            }
        });
        intent
    }

    fn account_tab(&mut self, ui: &mut eframe::egui::Ui) -> Option<SettingsIntent> {
        use eframe::egui::{Color32, RichText};
        let mut intent = None;
        if ui.button("Tải lại hộp thư dùng chung").on_hover_text("Gắn các hộp thư được chia sẻ cho tài khoản này").clicked() {
            intent = Some(SettingsIntent::RefreshShared);
        }
        if ui.button("Tiếp tục đồng bộ sau khi đăng nhập lại").clicked() {
            intent = Some(SettingsIntent::ResumeAccount);
        }
        ui.separator();
        ui.label(RichText::new("Gỡ tài khoản").strong().color(Color32::from_rgb(190, 40, 40)));
        ui.checkbox(&mut self.purge, "Xóa cả thư đã lưu trên máy này");
        if ui.button("Gỡ tài khoản khỏi VietMail").clicked() {
            intent = Some(SettingsIntent::RemoveAccount { purge: self.purge });
        }
        intent
    }
}

fn field_name(f: RuleField) -> &'static str {
    match f {
        RuleField::From => "Người gửi",
        RuleField::To => "Người nhận",
        RuleField::Cc => "Cc",
        RuleField::Subject => "Tiêu đề",
    }
}

fn condition_rows(ui: &mut eframe::egui::Ui, rule: usize, conditions: &mut Vec<Condition>) {
    use eframe::egui;
    let mut remove = None;
    for (j, c) in conditions.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.label("Nếu");
            egui::ComboBox::from_id_salt(("field", rule, j)).selected_text(field_name(c.field)).show_ui(ui, |ui| {
                for f in [RuleField::From, RuleField::To, RuleField::Cc, RuleField::Subject] {
                    ui.selectable_value(&mut c.field, f, field_name(f));
                }
            });
            egui::ComboBox::from_id_salt(("op", rule, j))
                .selected_text(if c.op == TextOp::Contains { "chứa" } else { "là" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut c.op, TextOp::Contains, "chứa");
                    ui.selectable_value(&mut c.op, TextOp::Is, "là");
                });
            ui.text_edit_singleline(&mut c.value);
            if ui.small_button("✕").clicked() {
                remove = Some(j);
            }
        });
    }
    if let Some(j) = remove {
        conditions.remove(j);
    }
    if ui.small_button("+ điều kiện").clicked() {
        conditions.push(Condition { field: RuleField::Subject, op: TextOp::Contains, value: String::new() });
    }
}

fn action_name(a: &Action, folders: &[(MailboxId, String)]) -> String {
    match a {
        Action::MoveTo { mailbox } => {
            let name = folders.iter().find(|(id, _)| id == mailbox).map_or("?", |(_, n)| n.as_str());
            format!("Chuyển tới {name}")
        }
        Action::AddLabel { .. } => "Gắn nhãn".into(),
        Action::MarkRead => "Đánh dấu đã đọc".into(),
        Action::Flag => "Gắn cờ".into(),
        Action::Forward { to } => format!("Chuyển tiếp tới {}", to.addr),
    }
}

fn action_rows(ui: &mut eframe::egui::Ui, rule: usize, actions: &mut Vec<Action>, folders: &[(MailboxId, String)]) {
    use eframe::egui;
    let mut remove = None;
    for (j, a) in actions.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.label("thì");
            match a {
                Action::MoveTo { mailbox } => {
                    let current = folders.iter().find(|(id, _)| id == mailbox).map_or("?", |(_, n)| n.as_str()).to_owned();
                    ui.label("chuyển tới");
                    egui::ComboBox::from_id_salt(("move", rule, j)).selected_text(current).show_ui(ui, |ui| {
                        for (id, name) in folders {
                            ui.selectable_value(mailbox, *id, name);
                        }
                    });
                }
                Action::Forward { to } => {
                    ui.label("chuyển tiếp tới");
                    let mut addr = to.addr.clone();
                    if ui.text_edit_singleline(&mut addr).changed() {
                        *to = EmailAddress::new(addr.trim());
                    }
                }
                other => {
                    ui.label(action_name(other, folders));
                }
            }
            if ui.small_button("✕").clicked() {
                remove = Some(j);
            }
        });
    }
    if let Some(j) = remove {
        actions.remove(j);
    }
    ui.horizontal(|ui| {
        ui.label("Thêm hành động:");
        if ui.small_button("Đã đọc").clicked() {
            actions.push(Action::MarkRead);
        }
        if ui.small_button("Gắn cờ").clicked() {
            actions.push(Action::Flag);
        }
        if let Some((first, _)) = folders.first()
            && ui.small_button("Chuyển thư mục").clicked()
        {
            actions.push(Action::MoveTo { mailbox: *first });
        }
        if ui.small_button("Chuyển tiếp").on_hover_text("Chỉ khi máy chủ chạy bộ lọc (Sieve)").clicked() {
            actions.push(Action::Forward { to: EmailAddress::new("") });
        }
    });
}
