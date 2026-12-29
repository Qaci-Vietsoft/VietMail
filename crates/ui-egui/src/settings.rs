//! The settings window of one account: general appearance info, filter
//! rules, automatic replies, signatures, security (organisation domains, then S/MIME and OpenPGP
//! as two independent cards: S/MIME runs on Windows CNG with the local `trust-anchors` folder for
//! domestic root CAs, OpenPGP on Gpg4win's `gpg-agent`), the AI assistant ([`crate::ai`]: Gemini
//! linked first, an official API key as the fallback, one provider per account) and the account
//! itself (shared mailboxes, sign-in again, removal).
//!
//! Like the compose window it edits copies and hands whole values back to the engine
//! ([`Command::SaveRules`], [`Command::SetSignatures`], [`Command::SetSecurityPolicy`]), which
//! validates them.

use std::path::{Path, PathBuf};

use vietmail_core_types::{AccountId, EmailAddress, MailboxId, RuleId, UtcTimestamp};
use vietmail_engine::{RemoteImagesMode, SecurityPolicy, SignatureBlock, Signatures};
use vietmail_model::{Action, AutoReply, Condition, MatchMode, QuickAction, QuickStep, Rule, RuleField, TextOp};

use crate::ai::{AiIntent, AiSetup};
use crate::icons::Icon;
use crate::integrations::Integration;
use crate::texts;
use crate::theme::{self, Palette, Tone};
use crate::widgets;

/// The tabs of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// The window's own preferences (this machine, every account).
    General,
    Rules,
    QuickSteps,
    AutoReply,
    Signatures,
    Security,
    /// The AI assistant of the account: link, API key, disconnect.
    Ai,
    /// VietCalendar, vs-proof-vi and the VietSoft Suite (read-only status).
    Integrations,
    Account,
}

/// What the user asked of the settings window this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsIntent {
    SaveRules(Vec<Rule>),
    SaveAutoReply(AutoReply),
    SaveQuickSteps(Vec<QuickStep>),
    SaveSignatures(Signatures),
    SavePolicy(SecurityPolicy),
    /// Pick a `.pfx` / `.p12` file and import it with this password.
    ImportPkcs12 {
        password: String,
    },
    /// Pick an armoured OpenPGP public key file.
    ImportPublicKey,
    ConfirmFingerprint(String),
    RefreshShared,
    ResumeAccount,
    RemoveAccount {
        purge: bool,
    },
    /// Cài đặt › Trợ lý AI.
    Ai(AiIntent),
}

/// The open settings window.
pub struct Settings {
    pub account: AccountId,
    pub address: String,
    pub tab: Tab,
    /// `None` until the engine answered.
    pub rules: Option<Vec<Rule>>,
    /// The account's server runs filters itself (Sieve); `None`: not known.
    pub rules_on_server: Option<bool>,
    pub auto_reply: Option<AutoReplyForm>,
    pub quick_steps: Option<Vec<QuickStep>>,
    pub signatures: Option<(String, String)>,
    pub policy: Option<(String, String)>,
    /// The policy as the engine last gave it (the remote-image choice saves on top of it).
    saved_policy: Option<SecurityPolicy>,
    pfx_password: String,
    fingerprint: String,
    /// "Xóa cả dữ liệu trên máy" ticked (off by default: local mail is kept).
    pub purge: bool,
    /// The removal waiting for "Xác nhận": the `purge` choice it was asked with. Cleared by
    /// "Hủy", by leaving the tab, by confirming, and never carried to another window.
    confirm_removal: Option<bool>,
    /// Shared mailboxes mounted under this account: removed from this machine with it.
    pub shared_mailboxes: usize,
    pub note: Option<(String, bool)>,
    pub busy: bool,
    /// What this machine offers S/MIME and OpenPGP (`None`: not looked at).
    pub trust: Option<TrustSetup>,
    /// The V-Launcher (V-Eco) status: tone, badge and sentence (`None`: not shown).
    pub veco: Option<(Tone, &'static str, String)>,
    /// The VietSoft integrations configured beside the store (`None`: not looked at).
    pub integrations: Option<Vec<Integration>>,
    /// Cài đặt › Trợ lý AI.
    pub ai: AiSetup,
    /// Cài đặt › Bảo mật: your own S/MIME certificate and OpenPGP key (offered once the app
    /// connects it: `own_keys.connect(account, bridge.link())`).
    pub own_keys: crate::own_keys::OwnKeys,
    /// Cài đặt › Tài khoản: a new app password (offered once the app connects it).
    pub app_password: crate::app_password::AppPassword,
}

/// The local side of secure mail: where domestic root certificates go, how many are there, and
/// whether Gpg4win's agent was found. S/MIME needs none of the Gpg4win part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustSetup {
    /// The data directory (`send-prefs.json` is written there from Cài đặt › Chung).
    pub data_dir: PathBuf,
    /// `<data_dir>/trust-anchors`: `.pem` / `.cer` / `.crt` / `.der` root certificates there are
    /// trusted for S/MIME next to the Windows store (NEAC, VNPT-CA, Viettel-CA, BKAV-CA, FPT-CA).
    pub anchors_dir: PathBuf,
    /// Certificate files found in it.
    pub anchors: usize,
    /// `gpg-agent`'s socket file exists (Gpg4win installed and started once).
    pub gpg_agent: bool,
}

/// The extensions the Windows certificate adapter reads from the `trust-anchors` folder.
const ANCHOR_EXTENSIONS: [&str; 4] = ["pem", "cer", "crt", "der"];

impl TrustSetup {
    /// Looks at the data directory and the Gpg4win socket (file checks only, no connection).
    /// The `trust-anchors` folder is created when missing, so the path shown can be used at once.
    #[must_use]
    pub fn detect(data_dir: &Path) -> Self {
        let anchors_dir = data_dir.join("trust-anchors");
        let _ = std::fs::create_dir_all(&anchors_dir);
        let anchors = count_anchors(&anchors_dir);
        let gpg_agent = vietmail_platform_win::gpg_agent::GpgAgent::discover().is_some();
        Self { data_dir: data_dir.to_path_buf(), anchors_dir, anchors, gpg_agent }
    }
}

/// Root certificate files in `dir` (0 when it does not exist yet).
#[must_use]
pub fn count_anchors(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter(|e| {
                e.path()
                    .extension()
                    .and_then(std::ffi::OsStr::to_str)
                    .is_some_and(|ext| ANCHOR_EXTENSIONS.iter().any(|candidate| ext.eq_ignore_ascii_case(candidate)))
            })
            .count()
    })
}

impl Settings {
    #[must_use]
    pub fn new(account: AccountId, address: String) -> Self {
        Self {
            account,
            address,
            tab: Tab::General,
            rules: None,
            rules_on_server: None,
            auto_reply: None,
            quick_steps: None,
            signatures: None,
            policy: None,
            saved_policy: None,
            pfx_password: String::new(),
            fingerprint: String::new(),
            purge: false,
            confirm_removal: None,
            shared_mailboxes: 0,
            note: None,
            busy: false,
            trust: None,
            veco: None,
            integrations: None,
            ai: AiSetup::default(),
            own_keys: crate::own_keys::OwnKeys::default(),
            app_password: crate::app_password::AppPassword::default(),
        }
    }

    pub fn set_signatures(&mut self, s: &Signatures) {
        let text = |b: &Option<SignatureBlock>| b.as_ref().map(|b| b.text.clone()).unwrap_or_default();
        self.signatures = Some((text(&s.new_message), text(&s.reply_forward)));
    }

    pub fn set_quick_steps(&mut self, steps: &[QuickStep]) {
        self.quick_steps = Some(steps.to_vec());
    }

    pub fn set_auto_reply(&mut self, reply: Option<&AutoReply>, available: bool) {
        self.auto_reply = Some(AutoReplyForm::new(reply, available));
    }

    pub fn set_policy(&mut self, p: &SecurityPolicy) {
        self.policy = Some((p.organization_domains.join(", "), p.authserv_id.clone().unwrap_or_default()));
        self.saved_policy = Some(p.clone());
    }

    /// "Lưu chính sách": the policy with `domains` and `authserv` as typed. It is the one
    /// "Ảnh từ xa" changes from now on, so that choosing there does not bring the old one back.
    fn submit_policy(saved: &mut Option<SecurityPolicy>, domains: &str, authserv: &str) -> SettingsIntent {
        let policy = SecurityPolicy {
            organization_domains: domains
                .split([',', ';', ' '])
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(str::to_lowercase)
                .collect(),
            authserv_id: Some(authserv.trim().to_owned()).filter(|a| !a.is_empty()),
            remote_images: saved.as_ref().map(|p| p.remote_images).unwrap_or_default(),
        };
        *saved = Some(policy.clone());
        SettingsIntent::SavePolicy(policy)
    }

    /// Draws the window. `folders` are the account's folders the rules may move mail to.
    pub fn show(
        &mut self,
        ctx: &eframe::egui::Context,
        open: &mut bool,
        folders: &[(MailboxId, String)],
        now: UtcTimestamp,
    ) -> Option<SettingsIntent> {
        use eframe::egui;
        let mut intent = None;
        let tab_before = self.tab;
        // Tall enough for the security cards at 1280×800; never wider or taller than the window.
        let screen = ctx.content_rect();
        let max_w = (screen.width() - 24.0).clamp(280.0, 880.0);
        let max_h = (screen.height() - 48.0).max(220.0);
        let height = max_h.min(680.0);
        egui::Window::new(format!("Cài đặt — {}", self.address))
            .open(open)
            .constrain_to(screen.shrink(8.0))
            .default_size([max_w, height])
            .max_size([max_w, max_h])
            .show(ctx, |ui| {
                let narrow = ui.available_width() < 620.0;
                if narrow {
                    // Too narrow for a side menu: the sections wrap above the content.
                    ui.horizontal_wrapped(|ui| {
                        for (tab, name) in NAV.iter().flat_map(|(_, items)| items.iter()) {
                            ui.selectable_value(&mut self.tab, *tab, *name);
                        }
                    });
                    ui.separator();
                }
                ui.horizontal_top(|ui| {
                    if !narrow {
                        ui.vertical(|ui| {
                            ui.set_width(NAV_WIDTH);
                            for (group, items) in NAV {
                                widgets::section_label(ui, group);
                                for (tab, name) in *items {
                                    if nav_item(ui, name, self.tab == *tab).clicked() {
                                        self.tab = *tab;
                                    }
                                }
                            }
                        });
                        ui.separator();
                    }
                    ui.vertical(|ui| {
                        ui.add_space(4.0);
                        ui.label(theme::bold(tab_title(self.tab), 18.0).color(Palette::get(ui).heading));
                        ui.add_space(10.0);
                        egui::ScrollArea::vertical().max_height(ui.available_height() - 40.0).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            match self.tab {
                                Tab::General => self.general_tab(ui),
                                Tab::Rules => intent = self.rules_tab(ui, folders, now),
                                Tab::QuickSteps => intent = self.quick_steps_tab(ui, folders),
                                Tab::AutoReply => intent = self.auto_reply_tab(ui),
                                Tab::Signatures => intent = self.signatures_tab(ui),
                                Tab::Security => intent = self.security_tab(ui),
                                Tab::Ai => intent = self.ai.tab(ui).map(SettingsIntent::Ai),
                                Tab::Integrations => self.integrations_tab(ui),
                                Tab::Account => intent = self.account_tab(ui),
                            }
                        });
                    });
                });
                if let Some((note, error)) = &self.note {
                    use crate::theme::Tone;
                    let (tone, icon) = if *error {
                        (Tone::Bad, crate::icons::Icon::Alert)
                    } else {
                        (Tone::Ok, crate::icons::Icon::Check)
                    };
                    crate::widgets::banner(ui, tone, Some(icon), |ui| ui.label(note));
                }
                if self.busy {
                    ui.spinner();
                }
            });
        // A note belongs to the tab it was given on; an unconfirmed removal does not follow the
        // user to another tab.
        if intent.is_some() || self.tab != tab_before {
            self.note = None;
        }
        if self.tab != tab_before {
            self.confirm_removal = None;
        }
        intent
    }

    fn rules_tab(
        &mut self,
        ui: &mut eframe::egui::Ui,
        folders: &[(MailboxId, String)],
        now: UtcTimestamp,
    ) -> Option<SettingsIntent> {
        use eframe::egui::{self, RichText};
        let Some(rules) = &mut self.rules else {
            ui.spinner();
            return None;
        };
        let mut intent = None;
        ui.label(RichText::new(crate::texts::rules_where(self.rules_on_server, &self.address)).weak());
        let mut remove = None;
        for (i, rule) in rules.iter_mut().enumerate() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.checkbox(&mut rule.enabled, "");
                    ui.text_edit_singleline(&mut rule.name);
                    egui::ComboBox::from_id_salt(("mode", i))
                        .selected_text(if rule.match_mode == MatchMode::All {
                            "khớp mọi điều kiện"
                        } else {
                            "khớp một điều kiện"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut rule.match_mode, MatchMode::All, "khớp mọi điều kiện");
                            ui.selectable_value(&mut rule.match_mode, MatchMode::Any, "khớp một điều kiện");
                        });
                    if ui
                        .small_button(crate::icons::atom(crate::icons::Icon::Trash, 14.0))
                        .on_hover_text("Xóa bộ lọc")
                        .clicked()
                    {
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
        ui.label(theme::bold("Thư mới", theme::SIZE_BODY));
        ui.add(TextEdit::multiline(new_message).desired_rows(4).desired_width(f32::INFINITY));
        ui.add_space(6.0);
        ui.label(theme::bold("Trả lời và chuyển tiếp", theme::SIZE_BODY));
        ui.add(
            TextEdit::multiline(reply)
                .hint_text("Trống: dùng chữ ký thư mới")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        if ui.button(RichText::new("Lưu chữ ký").strong()).clicked() {
            let block =
                |t: &str| (!t.trim().is_empty()).then(|| SignatureBlock { text: t.to_owned(), html: String::new() });
            return Some(SettingsIntent::SaveSignatures(Signatures {
                new_message: block(new_message),
                reply_forward: block(reply),
            }));
        }
        None
    }

    /// "Chung": the theme, reading pane and density chosen in the header are remembered on
    /// their own, plus V-Launcher status when present.
    fn general_tab(&mut self, ui: &mut eframe::egui::Ui) {
        self.undo_send_section(ui);
        if let Some((tone, badge, text)) = &self.veco {
            section(ui, Icon::Globe, "V-Eco (V-Launcher)", Some((badge, *tone)), |ui| {
                ui.label(text.as_str()).on_hover_text(
                    "Khi mở từ V-Launcher, VietMail dùng phiên V-Eco của bạn; khi mở trực tiếp, VietMail chạy độc lập.",
                );
            });
        }
    }

    /// Cài đặt › Chung › Gửi thư: how long "Hoàn tác" holds a sent message (5–30 s), saved on
    /// this machine at once.
    fn undo_send_section(&mut self, ui: &mut eframe::egui::Ui) {
        use eframe::egui::{self, RichText};
        let Some(data_dir) = self.trust.as_ref().map(|t| t.data_dir.clone()) else { return };
        let current = crate::outbox::undo_send_seconds();
        let mut chosen = current;
        let mut failed = None;
        section(ui, Icon::Send, "Gửi thư", None, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Thời gian Hoàn tác gửi");
                egui::ComboBox::from_id_salt("undo-send-delay").selected_text(format!("{current} giây")).show_ui(
                    ui,
                    |ui| {
                        for secs in crate::outbox::UNDO_SEND_CHOICES {
                            ui.selectable_value(&mut chosen, secs, format!("{secs} giây"));
                        }
                    },
                );
            });
            ui.label(RichText::new("Thư chờ chừng ấy giây trước khi đi, để bạn kịp bấm Hoàn tác.").weak());
        });
        if chosen != current
            && let Err(e) = crate::outbox::set_undo_send_delay(&data_dir, chosen)
        {
            failed = Some(format!("Không lưu được thời gian Hoàn tác vào {}: {e}", data_dir.display()));
        }
        if let Some(note) = failed {
            self.note = Some((note, true));
        }
    }

    /// One read-only card per VietSoft integration: its state and its configuration file.
    fn integrations_tab(&self, ui: &mut eframe::egui::Ui) {
        use eframe::egui::RichText;
        let p = Palette::get(ui);
        ui.label(RichText::new("Do bộ cài VietSoft thiết lập. Thay đổi có hiệu lực khi mở lại VietMail.").weak());
        ui.add_space(8.0);
        for card in self.integrations.iter().flatten() {
            let kind = card.kind;
            section(ui, kind.icon(), kind.title(), Some(card.badge()), |ui| {
                ui.label(kind.purpose());
                ui.label(RichText::new(card.summary()).color(p.muted_fg));
                ui.add_space(4.0);
                let path = card.path.display().to_string();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&path).monospace().color(p.heading));
                    if ui.small_button("Sao chép đường dẫn").clicked() {
                        ui.ctx().copy_text(path.clone());
                    }
                });
            });
        }
    }

    /// "Ảnh từ xa": saved as soon as it changes.
    fn remote_images_section(&mut self, ui: &mut eframe::egui::Ui) -> Option<SettingsIntent> {
        let mut intent = None;
        section(ui, Icon::Image, "Ảnh từ xa", None, |ui| {
            let Some(saved) = &mut self.saved_policy else {
                ui.spinner();
                return;
            };
            let mut mode = saved.remote_images;
            ui.radio_value(&mut mode, RemoteImagesMode::Always, "Luôn hiện");
            ui.radio_value(&mut mode, RemoteImagesMode::Ask, "Hỏi trước khi hiện");
            ui.label(
                "Ảnh từ xa có thể cho người gửi biết bạn đã mở thư. Thư rác và thư đã giải mã không bao giờ tải ảnh từ xa.",
            );
            if mode != saved.remote_images {
                saved.remote_images = mode;
                intent = Some(SettingsIntent::SavePolicy(saved.clone()));
            }
        });
        intent
    }

    fn security_tab(&mut self, ui: &mut eframe::egui::Ui) -> Option<SettingsIntent> {
        use eframe::egui::{RichText, TextEdit};
        let mut intent = self.remote_images_section(ui);
        let trust = self.trust.clone();
        section(ui, Icon::ShieldCheck, "Chữ ký số S/MIME", None, |ui| {
            ui.label(texts::on_this_system("Ký và mã hóa thư bằng chứng thư số trong Windows hoặc USB Token."));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Mật khẩu tệp .pfx:");
                ui.add(TextEdit::singleline(&mut self.pfx_password).password(true).desired_width(160.0));
                if ui
                    .button("Nhập tệp .pfx / .p12…")
                    .on_hover_text(texts::on_this_system(
                        "Khóa riêng được đưa vào kho chứng thư của Windows, không lưu trong VietMail.",
                    ))
                    .clicked()
                {
                    intent = Some(SettingsIntent::ImportPkcs12 { password: std::mem::take(&mut self.pfx_password) });
                }
            });
            self.own_keys.smime_ui(ui);
            if let Some(trust) = &trust {
                ui.add_space(4.0);
                eframe::egui::CollapsingHeader::new("Chứng thư gốc trong nước")
                    .id_salt("anchors")
                    .default_open(false)
                    .show(ui, |ui| anchors_note(ui, trust));
            }
        });
        let no_gpg = texts::on_this_system("Chưa cài Gpg4win");
        let pgp_badge = trust
            .as_ref()
            .map(|t| if t.gpg_agent { ("Sẵn sàng", Tone::Ok) } else { (no_gpg.as_str(), Tone::Wait) });
        section(ui, Icon::Lock, &texts::on_this_system("OpenPGP (Gpg4win)"), pgp_badge, |ui| {
            if trust.as_ref().is_some_and(|t| !t.gpg_agent) {
                ui.label(texts::on_this_system(
                    "Cài Gpg4win, mở Kleopatra một lần rồi mở lại VietMail để ký và giải mã OpenPGP.",
                ));
            }
            self.own_keys.pgp_ui(ui);
            ui.add_space(4.0);
            if ui.button("Nhập khóa công khai của người nhận…").clicked() {
                intent = Some(SettingsIntent::ImportPublicKey);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Xác nhận dấu vân tay:");
                ui.add(
                    TextEdit::singleline(&mut self.fingerprint)
                        .hint_text("40 ký tự hex, đã đối chiếu trực tiếp")
                        .desired_width(300.0),
                );
                if ui.button("Xác nhận").clicked() && !self.fingerprint.trim().is_empty() {
                    intent = Some(SettingsIntent::ConfirmFingerprint(self.fingerprint.trim().replace(' ', "")));
                }
            });
        });
        self.own_keys.note_ui(ui);
        section(ui, Icon::Globe, "Tổ chức", None, |ui| match &mut self.policy {
            None => {
                ui.spinner();
            }
            Some((domains, authserv)) => {
                ui.label(theme::bold("Tên miền nội bộ", theme::SIZE_BODY));
                ui.add(
                    TextEdit::singleline(domains).hint_text("Nhập tên miền của tổ chức").desired_width(f32::INFINITY),
                );
                ui.label(
                    RichText::new("Thư từ tên miền khác được gắn nhãn \"bên ngoài\". Cách nhau bằng dấu phẩy.").weak(),
                )
                .on_hover_text(
                    "Cùng tên miền không xác thực danh tính người gửi. Để trống: Gmail cá nhân không gắn nhãn bên \
                     ngoài; tài khoản khác dùng tên miền của tài khoản.",
                );
                ui.add_space(6.0);
                ui.label(theme::bold("Máy chủ xác thực tin cậy (nâng cao)", theme::SIZE_BODY))
                    .on_hover_text("authserv-id trong tiêu đề Authentication-Results.");
                ui.add(
                    TextEdit::singleline(authserv)
                        .hint_text("Để trống nếu chưa biết máy chủ tin cậy")
                        .desired_width(f32::INFINITY),
                );
                if ui.button("Lưu chính sách").clicked() {
                    intent = Some(Self::submit_policy(&mut self.saved_policy, domains, authserv));
                }
            }
        });
        intent
    }

    fn quick_steps_tab(
        &mut self,
        ui: &mut eframe::egui::Ui,
        folders: &[(MailboxId, String)],
    ) -> Option<SettingsIntent> {
        use eframe::egui::{self, RichText};
        let Some(steps) = &mut self.quick_steps else {
            ui.spinner();
            return None;
        };
        ui.label(
            RichText::new("Chạy lần lượt các bước trên thư đang đọc. Chuyển, lưu trữ hoặc xóa phải là bước cuối.")
                .weak(),
        );
        let mut remove = None;
        for (i, step) in steps.iter_mut().enumerate() {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label("Tên");
                    ui.text_edit_singleline(&mut step.name);
                    if ui.small_button("Xóa thao tác").clicked() {
                        remove = Some(i);
                    }
                });
                let mut drop = None;
                for (j, action) in step.actions.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("{}.", j + 1));
                        egui::ComboBox::from_id_salt(("qs", i, j)).selected_text(quick_action_name(action)).show_ui(
                            ui,
                            |ui| {
                                for choice in action_choices(folders) {
                                    let label = quick_action_name(&choice);
                                    if ui
                                        .selectable_label(
                                            std::mem::discriminant(&choice) == std::mem::discriminant(action),
                                            label,
                                        )
                                        .clicked()
                                    {
                                        *action = choice;
                                    }
                                }
                            },
                        );
                        match action {
                            QuickAction::AddLabel { label } => {
                                ui.add(egui::TextEdit::singleline(label).hint_text("tên nhãn").desired_width(140.0));
                            }
                            QuickAction::MoveTo { mailbox } => {
                                let shown = folders
                                    .iter()
                                    .find(|(id, _)| id == mailbox)
                                    .map_or("(chọn)", |(_, n)| n.as_str());
                                egui::ComboBox::from_id_salt(("qs-to", i, j)).selected_text(shown).show_ui(ui, |ui| {
                                    for (id, name) in folders {
                                        ui.selectable_value(mailbox, *id, name);
                                    }
                                });
                            }
                            _ => {}
                        }
                        if ui
                            .small_button(crate::icons::atom(crate::icons::Icon::Close, 12.0))
                            .on_hover_text("Bỏ bước này")
                            .clicked()
                        {
                            drop = Some(j);
                        }
                    });
                }
                if let Some(j) = drop {
                    step.actions.remove(j);
                }
                if step.actions.len() < vietmail_model::MAX_QUICK_ACTIONS && ui.small_button("+ Thêm bước").clicked()
                {
                    step.actions.push(QuickAction::MarkRead);
                }
            });
        }
        if let Some(i) = remove {
            steps.remove(i);
        }
        let mut intent = None;
        ui.horizontal(|ui| {
            if ui.button("+ Thao tác nhanh mới").clicked() {
                steps.push(QuickStep {
                    name: format!("Thao tác {}", steps.len() + 1),
                    actions: vec![QuickAction::MarkRead],
                });
            }
            if ui.button("Lưu").clicked() {
                intent = Some(SettingsIntent::SaveQuickSteps(steps.clone()));
            }
        });
        intent
    }

    fn auto_reply_tab(&mut self, ui: &mut eframe::egui::Ui) -> Option<SettingsIntent> {
        use eframe::egui::{self, RichText};
        let Some(form) = &mut self.auto_reply else {
            ui.spinner();
            return None;
        };
        if !form.available {
            match web_auto_reply(&self.address) {
                Some((provider, steps, url)) => {
                    ui.label(format!("Với {provider}, hãy bật trả lời tự động trên trang web của {provider}:"));
                    ui.label(steps);
                    ui.hyperlink_to(format!("Mở cài đặt {provider}"), url);
                }
                None => {
                    ui.label("Máy chủ của tài khoản này không hỗ trợ trả lời tự động (Sieve vacation).");
                }
            }
            return None;
        }
        ui.label(
            RichText::new("Máy chủ tự trả lời, kể cả khi máy tắt. Mỗi người gửi nhận một thư trong số ngày đã chọn.")
                .weak(),
        );
        ui.checkbox(&mut form.enabled, "Bật trả lời tự động");
        ui.add_enabled_ui(form.enabled, |ui| {
            egui::Grid::new("auto_reply").num_columns(2).show(ui, |ui| {
                ui.label("Tiêu đề");
                ui.text_edit_singleline(&mut form.subject);
                ui.end_row();
                ui.label("Từ");
                ui.add(egui::TextEdit::singleline(&mut form.start).hint_text("dd/mm/yyyy hh:mm (trống: ngay)"));
                ui.end_row();
                ui.label("Đến");
                ui.add(egui::TextEdit::singleline(&mut form.end).hint_text("dd/mm/yyyy hh:mm (trống: đến khi tắt)"));
                ui.end_row();
                ui.label("Mỗi người gửi, cách");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut form.days).desired_width(40.0));
                    ui.label("ngày");
                });
                ui.end_row();
            });
            ui.checkbox(&mut form.internal_only, "Chỉ trả lời người trong tổ chức");
            ui.add(egui::TextEdit::multiline(&mut form.body).desired_rows(6).hint_text("Nội dung trả lời"));
        });
        if ui.button("Lưu lên máy chủ").clicked() {
            match form.value() {
                Ok(reply) => return Some(SettingsIntent::SaveAutoReply(reply)),
                Err(note) => self.note = Some((note.to_owned(), true)),
            }
        }
        None
    }

    fn account_tab(&mut self, ui: &mut eframe::egui::Ui) -> Option<SettingsIntent> {
        let mut intent = None;
        self.app_password.ui(ui);
        if self.app_password.available() {
            ui.separator();
        }
        if ui
            .button("Tải lại hộp thư dùng chung")
            .on_hover_text("Gắn các hộp thư được chia sẻ cho tài khoản này")
            .clicked()
        {
            intent = Some(SettingsIntent::RefreshShared);
        }
        if ui.button("Tiếp tục đồng bộ sau khi đăng nhập lại").clicked() {
            intent = Some(SettingsIntent::ResumeAccount);
        }
        ui.separator();
        if let Some(asked) = self.removal_section(ui) {
            intent = Some(asked);
        }
        intent
    }
}

/// Where a provider without Sieve vacation sets its automatic replies: name, steps, settings page.
#[must_use]
pub fn web_auto_reply(address: &str) -> Option<(&'static str, &'static str, &'static str)> {
    let domain = address.rsplit_once('@').map_or("", |(_, d)| d).to_ascii_lowercase();
    if crate::app_password::is_gmail(address) {
        Some((
            "Gmail",
            "Cài đặt › Xem tất cả chế độ cài đặt › Chung › Trả lời tự động › Bật, rồi Lưu thay đổi.",
            "https://mail.google.com/mail/u/0/#settings/general",
        ))
    } else if ["outlook.com", "hotmail.com", "live.com", "msn.com"].contains(&domain.as_str()) {
        Some((
            "Outlook",
            "Cài đặt › Thư › Trả lời tự động › Bật trả lời tự động, rồi Lưu.",
            "https://outlook.live.com/mail/0/options/mail/automaticReplies",
        ))
    } else {
        None
    }
}

/// A step of "Ngắt kết nối hoặc gỡ tài khoản".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalStep {
    /// The first button: show what will happen, nothing changes yet.
    Ask,
    Cancel,
    Confirm,
}

impl Settings {
    /// Moves the removal on by one step; only "Xác nhận" after "Ask", while nothing else is
    /// saving, asks the engine, once, with the choice that was shown.
    pub fn removal_step(&mut self, step: RemovalStep) -> Option<SettingsIntent> {
        match step {
            RemovalStep::Ask if !self.busy => self.confirm_removal = Some(self.purge),
            RemovalStep::Cancel => self.confirm_removal = None,
            RemovalStep::Confirm if !self.busy => {
                return self.confirm_removal.take().map(|purge| SettingsIntent::RemoveAccount { purge });
            }
            RemovalStep::Ask | RemovalStep::Confirm => {}
        }
        None
    }

    /// The removal waiting for confirmation, if any: its `purge` choice.
    #[must_use]
    pub fn pending_removal(&self) -> Option<bool> {
        self.confirm_removal
    }

    fn removal_section(&mut self, ui: &mut eframe::egui::Ui) -> Option<SettingsIntent> {
        use crate::widgets::{Kind, button};
        use eframe::egui::RichText;
        let p = Palette::get(ui);
        ui.label(crate::theme::bold("Ngắt kết nối hoặc gỡ tài khoản", crate::theme::SIZE_BODY).color(p.danger_fg));
        ui.label(RichText::new(REMOVAL_SERVER_SAFE).weak());
        let mut step = None;
        let idle = !self.busy;
        match self.confirm_removal {
            None => {
                ui.add_enabled_ui(idle, |ui| {
                    ui.checkbox(
                        &mut self.purge,
                        "Xóa cả dữ liệu của tài khoản này trên máy (thư, bản nháp, Hộp thư đi)",
                    );
                    let (label, icon) = if self.purge {
                        ("Gỡ và xóa dữ liệu trên máy…", Icon::Trash)
                    } else {
                        ("Ngắt kết nối (giữ thư trên máy)…", Icon::Close)
                    };
                    if button(ui, Kind::Danger, Some(icon), label, 32.0).clicked() {
                        step = Some(RemovalStep::Ask);
                    }
                });
            }
            Some(purge) => {
                crate::widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| {
                    for line in removal_summary(&self.address, purge, self.shared_mailboxes) {
                        ui.label(line);
                    }
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if button(ui, Kind::Secondary, Some(Icon::Close), "Hủy", 30.0).clicked() {
                            step = Some(RemovalStep::Cancel);
                        }
                        let confirm = if purge { "Gỡ và xóa trên máy" } else { "Ngắt kết nối" };
                        let icon = if purge { Icon::Trash } else { Icon::Check };
                        let clicked = ui.add_enabled_ui(idle, |ui| button(ui, Kind::Danger, Some(icon), confirm, 30.0));
                        if clicked.inner.clicked() {
                            step = Some(RemovalStep::Confirm);
                        }
                    });
                });
            }
        }
        step.and_then(|s| self.removal_step(s))
    }
}

/// Said with every removal: mail on the server is never touched by it.
const REMOVAL_SERVER_SAFE: &str = "Thư trên máy chủ không bị xóa. Quyền đã cấp cho VietMail ở phía nhà cung cấp \
     (ví dụ Google) chỉ thu hồi được trên trang tài khoản của họ.";

/// What the confirmation says before `address` is disconnected (`purge`: its data on this
/// machine is deleted too) with `shared` shared mailboxes mounted under it.
#[must_use]
pub fn removal_summary(address: &str, purge: bool, shared: usize) -> Vec<String> {
    let mut lines = if purge {
        vec![
            format!("Gỡ {address} và xóa dữ liệu của tài khoản này trên máy?"),
            "VietMail xóa thông tin đăng nhập của tài khoản khỏi máy, ngừng đồng bộ và xóa trên máy này: thư đã \
             tải, bản nháp chưa gửi và thư đang chờ trong Hộp thư đi (sẽ không được gửi). Không hoàn tác được."
                .to_owned(),
        ]
    } else {
        vec![
            format!("Ngắt kết nối {address}?"),
            "VietMail xóa thông tin đăng nhập của tài khoản khỏi máy và ngừng đồng bộ. Thư, bản nháp và Hộp thư \
             đi vẫn ở trên máy; tài khoản hiện ở trạng thái Ngoại tuyến. Thư trong Hộp thư đi không được gửi cho \
             đến khi bạn đăng nhập lại."
                .to_owned(),
        ]
    };
    if shared > 0 {
        lines.push(format!(
            "{shared} hộp thư dùng chung gắn dưới tài khoản này cũng bị gỡ và xóa khỏi máy này, kể cả khi giữ thư \
             của tài khoản chính."
        ));
    }
    lines.push(REMOVAL_SERVER_SAFE.to_owned());
    lines
}

/// The toast once `address` was disconnected (`purge`: and its data deleted here).
#[must_use]
pub fn removal_done(address: &str, purge: bool) -> String {
    if purge {
        format!("Đã gỡ {address} và xóa dữ liệu trên máy. Thư trên máy chủ không bị xóa.")
    } else {
        format!("Đã ngắt kết nối {address}. Thư vẫn ở trên máy; thư trên máy chủ không bị xóa.")
    }
}

/// The side menu: groups of sections, in the order shown.
const NAV: &[(&str, &[(Tab, &str)])] = &[
    ("Thư", &[(Tab::General, "Chung"), (Tab::Signatures, "Chữ ký"), (Tab::AutoReply, "Trả lời tự động")]),
    ("Sắp xếp", &[(Tab::Rules, "Bộ lọc"), (Tab::QuickSteps, "Thao tác nhanh")]),
    ("Bảo vệ & AI", &[(Tab::Ai, "Trợ lý AI"), (Tab::Security, "Bảo mật")]),
    ("Tài khoản", &[(Tab::Account, "Tài khoản"), (Tab::Integrations, "Nâng cao")]),
];

/// Width of the side menu.
const NAV_WIDTH: f32 = 170.0;

/// The heading of a section, as named in the side menu.
#[must_use]
pub fn tab_title(tab: Tab) -> &'static str {
    NAV.iter().flat_map(|(_, items)| items.iter()).find(|(t, _)| *t == tab).map_or("", |(_, name)| *name)
}

/// One entry of the side menu: brand tint and bold while selected.
fn nav_item(ui: &mut eframe::egui::Ui, name: &str, selected: bool) -> eframe::egui::Response {
    use eframe::egui::{self, FontId, Sense, vec2};
    let p = Palette::get(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            p.brand_tint_bg
        } else if response.hovered() {
            p.muted
        } else {
            egui::Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, theme::radius(theme::R_SM), fill);
        let family = if selected { theme::bold_family() } else { theme::medium_family() };
        let color = if selected { p.brand_tint_fg } else { p.fg };
        let g = ui.painter().layout_no_wrap(name.to_owned(), FontId::new(theme::SIZE_BODY, family), color);
        ui.painter().galley(egui::pos2(rect.left() + 12.0, rect.center().y - g.size().y / 2.0), g, color);
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, name));
    response
}

/// One group of settings: a bordered block with an icon, a title, an optional status pill on
/// the right, then its content.
fn section(
    ui: &mut eframe::egui::Ui,
    icon: Icon,
    title: &str,
    badge: Option<(&str, Tone)>,
    add: impl FnOnce(&mut eframe::egui::Ui),
) {
    use eframe::egui;
    let p = Palette::get(ui);
    egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(theme::radius(theme::R_SM))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                crate::icons::show(ui, icon, 18.0, p.heading);
                ui.label(theme::bold(title, theme::SIZE_BODY).color(p.heading));
                if let Some((text, tone)) = badge {
                    widgets::pill(ui, None, text, tone);
                }
            });
            ui.add_space(4.0);
            add(ui);
        });
    ui.add_space(10.0);
}

/// Where domestic root certificates go, with what is there now and a button to copy the path.
fn anchors_note(ui: &mut eframe::egui::Ui, trust: &TrustSetup) {
    use eframe::egui::RichText;
    let p = Palette::get(ui);
    ui.label(
        "Khi chữ ký báo \"không thuộc tổ chức cấp tin cậy\" (NEAC, VNPT-CA, Viettel-CA, BKAV-CA, FPT-CA…), chép \
         chứng thư gốc vào thư mục này rồi mở lại VietMail:",
    );
    let path = trust.anchors_dir.display().to_string();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&path).monospace().color(p.heading));
        if ui.small_button("Sao chép đường dẫn").clicked() {
            ui.ctx().copy_text(path.clone());
        }
    });
    let found = match trust.anchors {
        0 if !trust.anchors_dir.is_dir() => "Thư mục chưa có: tạo thư mục này rồi chép chứng thư vào.".to_owned(),
        0 => "Chưa có chứng thư gốc nào trong thư mục.".to_owned(),
        n => format!("Đang tin cậy thêm {n} chứng thư gốc từ thư mục này."),
    };
    ui.label(RichText::new(found).weak());
}

/// The automatic reply being edited: dates and days as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoReplyForm {
    pub available: bool,
    pub enabled: bool,
    pub subject: String,
    pub body: String,
    pub start: String,
    pub end: String,
    pub days: String,
    pub internal_only: bool,
}

impl AutoReplyForm {
    fn new(reply: Option<&AutoReply>, available: bool) -> Self {
        let when = |t: Option<UtcTimestamp>| t.map(texts::date_time).unwrap_or_default();
        match reply {
            Some(r) => Self {
                available,
                enabled: r.enabled,
                subject: r.subject.clone(),
                body: r.body.clone(),
                start: when(r.start_at),
                end: when(r.end_at),
                days: r.days.to_string(),
                internal_only: r.internal_only,
            },
            None => Self {
                available,
                enabled: false,
                subject: "Trả lời tự động".into(),
                body: String::new(),
                start: String::new(),
                end: String::new(),
                days: "1".into(),
                internal_only: false,
            },
        }
    }

    /// The value to save, or what is wrong with the form.
    pub fn value(&self) -> Result<AutoReply, &'static str> {
        let when = |s: &str| -> Result<Option<UtcTimestamp>, &'static str> {
            if s.trim().is_empty() {
                Ok(None)
            } else {
                texts::parse_local_time(s).map(Some).ok_or("Ngày giờ phải có dạng dd/mm/yyyy hh:mm.")
            }
        };
        let days =
            self.days.trim().parse::<u32>().ok().filter(|d| (1..=30).contains(d)).ok_or("Số ngày phải từ 1 đến 30.")?;
        Ok(AutoReply {
            enabled: self.enabled,
            subject: self.subject.trim().to_owned(),
            body: self.body.clone(),
            start_at: when(&self.start)?,
            end_at: when(&self.end)?,
            days,
            internal_only: self.internal_only,
        })
    }
}

fn quick_action_name(a: &QuickAction) -> &'static str {
    match a {
        QuickAction::AddLabel { .. } => "Gắn nhãn",
        QuickAction::MarkRead => "Đánh dấu đã đọc",
        QuickAction::MarkUnread => "Đánh dấu chưa đọc",
        QuickAction::Flag => "Gắn cờ",
        QuickAction::Pin => "Ghim",
        QuickAction::MoveTo { .. } => "Chuyển tới thư mục",
        QuickAction::Archive => "Lưu trữ",
        QuickAction::Delete => "Xóa",
    }
}

/// One of each action, the folder ones pointing at the first folder.
fn action_choices(folders: &[(MailboxId, String)]) -> Vec<QuickAction> {
    let mut all = vec![
        QuickAction::AddLabel { label: String::new() },
        QuickAction::MarkRead,
        QuickAction::MarkUnread,
        QuickAction::Flag,
        QuickAction::Pin,
    ];
    if let Some((first, _)) = folders.first() {
        all.push(QuickAction::MoveTo { mailbox: *first });
    }
    all.extend([QuickAction::Archive, QuickAction::Delete]);
    all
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
            if ui.small_button(crate::icons::atom(crate::icons::Icon::Close, 12.0)).on_hover_text("Bỏ").clicked() {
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
                    let current =
                        folders.iter().find(|(id, _)| id == mailbox).map_or("?", |(_, n)| n.as_str()).to_owned();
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
            if ui.small_button(crate::icons::atom(crate::icons::Icon::Close, 12.0)).on_hover_text("Bỏ").clicked() {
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
        if ui.small_button("Chuyển tiếp").on_hover_text("Chỉ khi máy chủ chạy bộ lọc (Sieve)").clicked()
        {
            actions.push(Action::Forward { to: EmailAddress::new("") });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_without_sieve_point_to_their_own_auto_reply_page() {
        let gmail = web_auto_reply("An@Gmail.com").unwrap();
        assert_eq!(gmail.0, "Gmail");
        assert!(gmail.2.starts_with("https://mail.google.com/"));
        assert_eq!(web_auto_reply("an@hotmail.com").map(|w| w.0), Some("Outlook"));
        assert_eq!(web_auto_reply("an@company.edu.vn"), None);
    }

    /// One frame of the "Ảnh từ xa" section with `events`; the text's places by its words.
    fn remote_images_frame(
        st: &mut Settings,
        ctx: &eframe::egui::Context,
        events: Vec<eframe::egui::Event>,
    ) -> (Option<SettingsIntent>, Vec<(String, eframe::egui::Rect)>) {
        use eframe::egui;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut intent = None;
        let mut out = ctx.run_ui(input, |ui| intent = st.remote_images_section(ui));
        out.textures_delta.clear();
        let texts = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                _ => None,
            })
            .collect();
        (intent, texts)
    }

    #[test]
    fn choosing_remote_images_keeps_the_policy_just_saved() {
        use eframe::egui;
        let mut st = Settings::new(AccountId::new(), "an@gmail.com".into());
        st.set_policy(&SecurityPolicy { remote_images: RemoteImagesMode::Always, ..SecurityPolicy::default() });
        let typed = Settings::submit_policy(&mut st.saved_policy, "Truong.edu.vn, khoa.edu.vn", " mx.truong.edu.vn ");
        let SettingsIntent::SavePolicy(typed) = typed else { panic!("{typed:?}") };
        assert_eq!(typed.organization_domains, ["truong.edu.vn", "khoa.edu.vn"]);
        assert_eq!(typed.remote_images, RemoteImagesMode::Always);

        let ctx = egui::Context::default();
        crate::theme::install(&ctx, false);
        remote_images_frame(&mut st, &ctx, Vec::new());
        let (_, texts) = remote_images_frame(&mut st, &ctx, Vec::new());
        let at = texts.iter().find(|(t, _)| t == "Hỏi trước khi hiện").map(|(_, r)| r.center()).unwrap();
        let press = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        remote_images_frame(&mut st, &ctx, vec![egui::Event::PointerMoved(at)]);
        let down = remote_images_frame(&mut st, &ctx, vec![press(true)]).0;
        let up = remote_images_frame(&mut st, &ctx, vec![press(false)]).0;
        let expected = SecurityPolicy { remote_images: RemoteImagesMode::Ask, ..typed };
        assert_eq!(down.or(up), Some(SettingsIntent::SavePolicy(expected)));
    }

    #[test]
    fn removal_needs_a_confirmation_with_the_choice_shown_and_cancel_changes_nothing() {
        let mut st = Settings::new(AccountId::new(), "an@gmail.com".into());
        assert_eq!(st.removal_step(RemovalStep::Confirm), None, "nothing to confirm yet");
        st.removal_step(RemovalStep::Ask);
        assert_eq!(st.pending_removal(), Some(false), "local mail is kept by default");
        assert_eq!(st.removal_step(RemovalStep::Cancel), None);
        assert_eq!((st.pending_removal(), st.removal_step(RemovalStep::Confirm)), (None, None));

        // The choice confirmed is the one shown, even if the box changes behind the dialog.
        st.purge = true;
        st.removal_step(RemovalStep::Ask);
        st.purge = false;
        assert_eq!(st.removal_step(RemovalStep::Confirm), Some(SettingsIntent::RemoveAccount { purge: true }));
        assert_eq!(st.removal_step(RemovalStep::Confirm), None, "asked once");
    }

    #[test]
    fn removal_is_not_asked_or_confirmed_while_the_window_is_saving() {
        let mut st = Settings::new(AccountId::new(), "an@gmail.com".into());
        st.busy = true;
        st.removal_step(RemovalStep::Ask);
        assert_eq!(st.pending_removal(), None);
        st.busy = false;
        st.removal_step(RemovalStep::Ask);
        st.busy = true;
        assert_eq!(st.removal_step(RemovalStep::Confirm), None);
        assert_eq!(st.pending_removal(), Some(false), "still waiting once the save is done");
    }

    #[test]
    fn the_confirmation_names_the_account_and_what_stays_or_goes() {
        let keep = removal_summary("an@gmail.com", false, 0).join(" ");
        assert!(keep.contains("Ngắt kết nối an@gmail.com?") && keep.contains("vẫn ở trên máy"));
        assert!(keep.contains("Thư trên máy chủ không bị xóa") && !keep.contains("hộp thư dùng chung"));
        let purge = removal_summary("an@gmail.com", true, 2).join(" ");
        assert!(purge.contains("Gỡ an@gmail.com") && purge.contains("bản nháp chưa gửi"));
        assert!(purge.contains("Hộp thư đi") && purge.contains("Không hoàn tác được"));
        assert!(purge.contains("2 hộp thư dùng chung") && purge.contains("Thư trên máy chủ không bị xóa"));
        assert!(removal_done("an@gmail.com", false).contains("Thư vẫn ở trên máy"));
        assert!(removal_done("an@gmail.com", true).contains("xóa dữ liệu trên máy"));
    }

    #[test]
    fn the_auto_reply_form_round_trips_and_checks_its_fields() {
        let reply = AutoReply {
            enabled: true,
            subject: "Nghỉ phép".into(),
            body: "Tôi nghỉ đến 25/12.".into(),
            start_at: texts::parse_local_time("20/12/2026 00:00"),
            end_at: texts::parse_local_time("25/12/2026 23:59"),
            days: 3,
            internal_only: true,
        };
        let form = AutoReplyForm::new(Some(&reply), true);
        assert_eq!(form.start, "20/12/2026 00:00");
        assert_eq!(form.value(), Ok(reply));
        assert!(AutoReplyForm { days: "0".into(), ..form.clone() }.value().is_err());
        assert!(AutoReplyForm { end: "25-12-2026".into(), ..form.clone() }.value().is_err());
        let open_ended = AutoReplyForm { start: String::new(), end: " ".into(), ..form }.value().unwrap();
        assert_eq!((open_ended.start_at, open_ended.end_at), (None, None));
        assert!(!AutoReplyForm::new(None, false).enabled);
    }
}
