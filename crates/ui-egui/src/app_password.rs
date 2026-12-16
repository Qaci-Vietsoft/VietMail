//! Cài đặt › Tài khoản: enter a new app password for an account that already exists (the
//! provider revoked the old one, or the user changed it). The server checks the password before
//! it replaces the stored one; the account keeps its mail, drafts and outbox.
//!
//! The panel runs its own engine jobs through an [`EngineLink`] given by the app when the
//! settings window opens. Drawing is kept in [`AppPassword::ui`] so a redesigned settings window
//! can place it anywhere.

use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, RichText};
use vietmail_core_types::{AccountId, ErrorCode};
use zeroize::Zeroizing;

use crate::bridge::EngineLink;
use crate::texts;

/// Where Google issues app passwords.
pub const GOOGLE_APP_PASSWORDS: &str = "https://myaccount.google.com/apppasswords";

/// A job's answer.
#[derive(Debug)]
pub enum Reply {
    /// Whether the account signs in with a password VietMail stores (not OAuth, not a shared
    /// mailbox mounted under another account).
    Kind { uses_password: bool },
    /// The server accepted the new password and the account reconnected with it.
    Saved,
}

/// The app-password part of Cài đặt › Tài khoản for one account.
#[derive(Default)]
pub struct AppPassword {
    link: Option<EngineLink>,
    account: Option<AccountId>,
    gmail: bool,
    /// `None` until the host answered.
    uses_password: Option<bool>,
    password: Zeroizing<String>,
    pending: Option<Receiver<Result<Reply, ErrorCode>>>,
    /// What to tell the user (`true`: an error).
    pub note: Option<(String, bool)>,
    /// Set when a new password was saved, until the app takes it ([`Self::take_saved`]).
    saved: Option<AccountId>,
}

impl AppPassword {
    /// The app's engine link for `account` (the settings window just opened): asks whether the
    /// account uses an app password.
    pub fn connect(&mut self, account: AccountId, address: &str, link: EngineLink) {
        self.account = Some(account);
        self.gmail = is_gmail(address);
        self.pending = Some(link.spawn(move |host| async move {
            let has_server = host.servers()?.contains_key(&account);
            let oauth = host.oauth_configs()?.contains_key(&account);
            Ok(Reply::Kind { uses_password: has_server && !oauth })
        }));
        self.link = Some(link);
    }

    /// The panel is shown: the account signs in with a stored password.
    #[must_use]
    pub fn available(&self) -> bool {
        self.link.is_some() && self.uses_password == Some(true)
    }

    #[must_use]
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// The account whose new password was just saved, once.
    pub fn take_saved(&mut self) -> Option<AccountId> {
        self.saved.take()
    }

    /// Sends the typed password to the server for checking; saved only if accepted.
    pub fn submit(&mut self) {
        let (Some(link), Some(account)) = (&self.link, self.account) else { return };
        let password = Zeroizing::new(self.password.trim().to_owned());
        if password.is_empty() || self.busy() {
            return;
        }
        self.note = None;
        self.pending = Some(link.spawn(move |host| async move {
            host.update_password(account, password).await.map(|()| Reply::Saved)
        }));
    }

    /// Takes a finished job's answer (each frame).
    pub fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        let reply = match rx.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(ErrorCode::NetworkUnavailable),
        };
        self.pending = None;
        self.settle(reply);
    }

    /// Applies a job's answer.
    pub fn settle(&mut self, reply: Result<Reply, ErrorCode>) {
        match reply {
            Ok(Reply::Kind { uses_password }) => self.uses_password = Some(uses_password),
            Ok(Reply::Saved) => {
                self.password = Zeroizing::default();
                self.saved = self.account;
                self.note = Some(("Đã lưu mật khẩu mới. VietMail đang đồng bộ lại.".to_owned(), false));
            }
            // The kind could not be read: offer nothing rather than a field that cannot work.
            Err(_) if self.uses_password.is_none() => self.uses_password = Some(false),
            Err(e) => self.note = Some((password_error(&e, self.gmail), true)),
        }
    }

    /// "Mật khẩu ứng dụng": the field, "Kiểm tra và lưu" and the last answer.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll();
        if !self.available() {
            return;
        }
        ui.add_space(4.0);
        ui.label(RichText::new("Mật khẩu ứng dụng").strong());
        let hint = if self.gmail {
            "Google đã thu hồi hoặc bạn đã đổi mật khẩu? Tạo mật khẩu ứng dụng mới (16 ký tự) rồi dán vào đây."
        } else {
            "Đã đổi mật khẩu thư? Nhập mật khẩu mới vào đây."
        };
        ui.label(RichText::new(hint).weak());
        if self.gmail {
            ui.hyperlink_to("Mở trang mật khẩu ứng dụng của Google", GOOGLE_APP_PASSWORDS);
        }
        let mut submit = false;
        ui.horizontal(|ui| {
            let field = ui.add_enabled(
                !self.busy(),
                egui::TextEdit::singleline(&mut *self.password).password(true).hint_text("Mật khẩu mới"),
            );
            submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ready = !self.busy() && !self.password.trim().is_empty();
            submit |= ui
                .add_enabled(ready, egui::Button::new("Kiểm tra và lưu"))
                .on_hover_text("VietMail thử đăng nhập bằng mật khẩu này trước; máy chủ không nhận thì mật khẩu cũ được giữ.")
                .clicked();
            if self.busy() {
                ui.spinner();
            }
        });
        if submit {
            self.submit();
        }
        if let Some((note, error)) = &self.note {
            let color = if *error { crate::theme::Palette::get(ui).danger } else { ui.visuals().text_color() };
            ui.label(RichText::new(note).color(color));
        }
    }
}

/// A Gmail address (`gmail.com`, `googlemail.com`).
#[must_use]
pub fn is_gmail(address: &str) -> bool {
    let domain = address.rsplit_once('@').map_or("", |(_, d)| d).to_ascii_lowercase();
    domain == "gmail.com" || domain == "googlemail.com"
}

/// Why the new password was not saved, for the user. The old one is always kept.
#[must_use]
pub fn password_error(e: &ErrorCode, gmail: bool) -> String {
    match e {
        ErrorCode::AuthRequired { .. } if gmail => "Google không nhận mật khẩu này, mật khẩu cũ vẫn giữ nguyên. Hãy dùng \
             mật khẩu ứng dụng 16 ký tự do Google tạo, không phải mật khẩu đăng nhập Gmail."
            .to_owned(),
        ErrorCode::AuthRequired { .. } => {
            "Máy chủ không nhận mật khẩu này, mật khẩu cũ vẫn giữ nguyên. Kiểm tra lại rồi thử lần nữa.".to_owned()
        }
        ErrorCode::NetworkUnavailable | ErrorCode::ServerTemporarilyUnavailable { .. } => {
            "Không kết nối được máy chủ nên chưa kiểm tra được, mật khẩu chưa đổi. Thử lại khi có mạng.".to_owned()
        }
        other => format!("Chưa lưu được mật khẩu mới: {}", texts::error(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_offered_until_the_account_is_known_to_use_a_password() {
        let mut panel = AppPassword::default();
        assert!(!panel.available());
        panel.password = Zeroizing::new("abcd efgh ijkl mnop".into());
        panel.submit();
        assert!(!panel.busy(), "no engine link: nothing runs");
        panel.settle(Ok(Reply::Kind { uses_password: false }));
        assert!(!panel.available(), "OAuth or shared accounts get no password field");
    }

    #[test]
    fn a_saved_password_is_cleared_and_reported_once() {
        let account = AccountId::new();
        let mut panel = AppPassword { account: Some(account), uses_password: Some(true), ..AppPassword::default() };
        panel.password = Zeroizing::new("new-pass".into());
        panel.settle(Ok(Reply::Saved));
        assert!(panel.password.is_empty());
        assert_eq!(panel.take_saved(), Some(account));
        assert_eq!(panel.take_saved(), None);
        assert!(panel.note.as_ref().is_some_and(|(n, e)| !e && n.contains("Đã lưu")));
    }

    #[test]
    fn a_refused_password_says_the_old_one_is_kept() {
        let account = AccountId::new();
        let mut panel = AppPassword { account: Some(account), uses_password: Some(true), gmail: true, ..AppPassword::default() };
        panel.settle(Err(ErrorCode::AuthRequired { account }));
        let (note, error) = panel.note.clone().unwrap();
        assert!(error && note.contains("16 ký tự") && note.contains("giữ nguyên"), "{note}");
        assert!(password_error(&ErrorCode::NetworkUnavailable, false).contains("chưa đổi"));
        assert_eq!(panel.take_saved(), None);
    }

    #[test]
    fn gmail_addresses_are_recognised() {
        assert!(is_gmail("An@Gmail.com"));
        assert!(is_gmail("an@googlemail.com"));
        assert!(!is_gmail("an@company.edu.vn"));
    }
}
