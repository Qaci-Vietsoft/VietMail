//! "Đăng nhập với Google" outside the add-account dialog: the first-run screen (a data directory
//! without accounts), the "Đăng nhập lại" block of a Gmail account that needs its grant again,
//! and the attempt bookkeeping both share with the dialog.
//!
//! One browser sign-in runs at a time. Every try gets a new attempt number; a reply carrying an
//! older number (a try the user cancelled or replaced) never changes what the screen shows. The
//! host side gives each try its own loopback port and ignores redirects of other tries.

use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use vietmail_core_types::{AccountId, ErrorCode, InputField, OAuthFailure, PlatformService, ProviderKind};
use vietmail_engine::{AccountStatus, AccountView};

use crate::account_form::OAUTH_WAIT;
use crate::icons::{self, Icon};
use crate::texts::{self, google};
use crate::theme::{self, Palette, Tone};
use crate::widgets::{self, Kind};

/// What a Google sign-in is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A new Gmail account (or, when VietMail holds that address already, the same account again).
    Add,
    /// The given Gmail account, whose grant was revoked, expired or lost: only its own address is
    /// accepted.
    Reconnect(AccountId),
}

/// The browser sign-in in progress, if any, and why the last one failed.
#[derive(Debug, Default)]
pub struct SignInState {
    last_attempt: u64,
    pending: Option<(u64, Purpose, Instant)>,
    /// Why the last try (from the first-run screen or a reconnect) did not finish, and what it
    /// was for: a reconnect error shows under that account only.
    error: Option<(Purpose, String)>,
    /// Google answered and the host is storing the grant and attaching the account: the try can
    /// no longer be cancelled (set by the window each frame).
    pub finishing: bool,
}

impl SignInState {
    /// Starts a try, replacing any try still waiting (its reply becomes stale); returns its number.
    pub fn start(&mut self, purpose: Purpose, now: Instant) -> u64 {
        self.last_attempt = self.last_attempt.wrapping_add(1);
        self.pending = Some((self.last_attempt, purpose, now));
        self.error = None;
        self.last_attempt
    }

    /// The try for `purpose` did not finish: `text` says why and what to do next.
    pub fn fail(&mut self, purpose: Purpose, text: String) {
        self.error = Some((purpose, text));
    }

    /// Why the last try for `purpose` did not finish.
    #[must_use]
    pub fn error_for(&self, purpose: Purpose) -> Option<&str> {
        self.error.as_ref().filter(|(p, _)| *p == purpose).map(|(_, text)| text.as_str())
    }

    /// Stops waiting: the running try's reply will be stale. Returns what it was for.
    pub fn cancel(&mut self) -> Option<Purpose> {
        self.pending.take().map(|(_, purpose, _)| purpose)
    }

    /// A reply of try `attempt` arrived: what it was for when it is the try being waited for (it
    /// then stops waiting), `None` for a stale reply.
    pub fn settle(&mut self, attempt: u64) -> Option<Purpose> {
        match self.pending {
            Some((current, purpose, _)) if current == attempt => {
                self.pending = None;
                Some(purpose)
            }
            _ => None,
        }
    }

    /// What the waiting try is for.
    #[must_use]
    pub fn waiting(&self) -> Option<Purpose> {
        self.pending.map(|(_, purpose, _)| purpose)
    }

    /// Whole seconds left before the host gives up on the browser.
    #[must_use]
    pub fn seconds_left(&self, now: Instant) -> Option<u64> {
        let (_, _, since) = self.pending?;
        Some(OAUTH_WAIT.saturating_sub(now.saturating_duration_since(since)).as_secs())
    }
}

/// A Gmail account of the user's own that is not connected: "Đăng nhập lại với Google" is
/// offered (an account whose grant was refused is `AuthRequired`; one whose grant could not be
/// loaded at start-up stays `Offline`).
#[must_use]
pub fn can_reconnect(view: &AccountView) -> bool {
    view.record.provider == ProviderKind::Gmail
        && view.record.shared.is_none()
        && !matches!(view.status, AccountStatus::Active)
}

/// Why a Google sign-in did not finish, and what to do next. `expected` is the address being
/// reconnected.
#[must_use]
pub fn error_text(e: &ErrorCode, expected: Option<&str>) -> String {
    match e {
        ErrorCode::InvalidInput { field: InputField::Account } => match expected {
            Some(address) => format!(
                "Bạn vừa chọn một tài khoản Google khác. Hãy đăng nhập lại đúng {address}; tài khoản này \
                 và thư nháp của nó không bị thay đổi."
            ),
            None => "Tài khoản này không còn trong VietMail.".to_owned(),
        },
        ErrorCode::InvalidInput { field: InputField::Server } => google::NOT_PACKAGED.to_owned(),
        ErrorCode::PlatformFailure { service: PlatformService::Browser } => {
            "Windows không mở được trình duyệt mặc định. Kiểm tra trình duyệt mặc định rồi bấm \"Thử lại\".".to_owned()
        }
        ErrorCode::OAuthFailed { reason: OAuthFailure::AccessDenied } => {
            "Bạn đã hủy hoặc từ chối cấp quyền trên trang Google. Bấm \"Thử lại\" khi sẵn sàng.".to_owned()
        }
        ErrorCode::AuthRequired { .. } => {
            "Google không nhận mã đăng nhập (có thể đã hết hạn). Bấm \"Thử lại\" để đăng nhập lại.".to_owned()
        }
        ErrorCode::NetworkUnavailable => "Không kết nối được tới Google: kiểm tra mạng rồi bấm \"Thử lại\".".to_owned(),
        other => texts::error(other),
    }
}

/// What the first-run screen asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WelcomeAction {
    /// "Đăng nhập với Google" (or "Thử lại").
    Google,
    /// Stop waiting for the browser.
    Cancel,
    /// "Xem thử hộp thư mẫu": the offline sample mailbox.
    Demo,
    /// Outlook, other IMAP/SMTP servers, VietSoft Mail: the add-account dialog.
    OtherAccount,
    GmailPassword,
}

/// The first-run screen: VietMail holds no account yet. Nothing is created until the user picks
/// Google sign-in or the sample mailbox.
pub fn welcome(ui: &mut egui::Ui, google_ready: bool, state: &SignInState, now: Instant) -> Option<WelcomeAction> {
    let mut action = None;
    let p = Palette::get(ui);
    egui::CentralPanel::default().frame(egui::Frame::new().fill(p.bg)).show(ui, |ui| {
        let width = (ui.available_width() - 48.0).clamp(300.0, 480.0);
        ui.add_space((ui.available_height() * 0.18).max(24.0));
        ui.vertical_centered(|ui| {
            ui.set_max_width(width);
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::hover());
                    icons::logo(ui.painter(), rect);
                    ui.label(theme::bold("Chào mừng đến VietMail", 18.0).color(p.heading));
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(if google_ready {
                        google::WELCOME
                    } else {
                        "Kết nối Gmail bằng mật khẩu ứng dụng của Google."
                    })
                    .color(p.fg),
                );
                ui.add_space(12.0);
                if google_ready {
                    action = google_button(ui, state, now).or(action);
                }
                if state.waiting().is_none() {
                    let (kind, label) = if google_ready {
                        (Kind::Secondary, "Dùng mật khẩu ứng dụng Gmail")
                    } else {
                        (Kind::Primary, "Thêm tài khoản Gmail")
                    };
                    if widgets::button(ui, kind, Some(Icon::Plus), label, 36.0).clicked() {
                        action = Some(WelcomeAction::GmailPassword);
                    }
                }
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);
                let idle = state.waiting().is_none();
                ui.horizontal_wrapped(|ui| {
                    let demo = ui.add_enabled_ui(idle, |ui| {
                        widgets::button(ui, Kind::Secondary, Some(Icon::Inbox), google::DEMO, 32.0)
                    });
                    if demo.inner.on_hover_text(google::DEMO_HINT).clicked() {
                        action = Some(WelcomeAction::Demo);
                    }
                    let other = ui.add_enabled_ui(idle, |ui| {
                        widgets::button(ui, Kind::Secondary, Some(Icon::Plus), google::OTHER_ACCOUNT, 32.0)
                    });
                    if other.inner.clicked() {
                        action = Some(WelcomeAction::OtherAccount);
                    }
                });
            });
        });
    });
    if state.waiting().is_some() {
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    action
}

fn google_button(ui: &mut egui::Ui, state: &SignInState, now: Instant) -> Option<WelcomeAction> {
    let mut action = None;
    if let Some(left) = state.seconds_left(now) {
        widgets::banner(ui, Tone::Info, Some(Icon::Globe), |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if state.finishing { google::FINISHING } else { google::WAITING });
            });
            if state.finishing {
                return;
            }
            ui.label(RichText::new(google::countdown(left)).small());
            ui.add_space(4.0);
            if widgets::button(ui, Kind::Secondary, Some(Icon::Close), "Hủy", 30.0).clicked() {
                action = Some(WelcomeAction::Cancel);
            }
        });
        return action;
    }
    let error = state.error_for(Purpose::Add);
    if let Some(error) = error {
        widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| ui.label(error));
        ui.add_space(6.0);
    }
    let label = if error.is_some() { google::RETRY } else { google::SIGN_IN };
    if widgets::button(ui, Kind::Primary, Some(Icon::ExternalLink), label, 38.0).clicked() {
        action = Some(WelcomeAction::Google);
    }
    ui.add_space(4.0);
    ui.label(RichText::new(google::READY).small());
    action
}

/// What the reconnect block asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectAction {
    Start,
    Cancel,
    /// Google sign-in is not packaged: open Cài đặt › Tài khoản to enter a new app password.
    EnterPassword,
}

/// "Đăng nhập lại với Google" under a Gmail account that is not connected ([`can_reconnect`]).
pub fn reconnect_block(
    ui: &mut egui::Ui,
    view: &AccountView,
    google_ready: bool,
    state: &SignInState,
    now: Instant,
) -> Option<ReconnectAction> {
    let mut action = None;
    let mine = state.waiting() == Some(Purpose::Reconnect(view.record.id));
    widgets::banner(ui, Tone::Wait, Some(Icon::Info), |ui| {
        if !google_ready {
            ui.label(RichText::new(google::NEW_APP_PASSWORD_HINT).small());
            if widgets::button(ui, Kind::Primary, Some(Icon::Settings), google::NEW_APP_PASSWORD, 28.0).clicked() {
                action = Some(ReconnectAction::EnterPassword);
            }
            return;
        }
        if mine {
            ui.horizontal(|ui| {
                ui.spinner();
                let text = if state.finishing { google::FINISHING } else { google::WAITING };
                ui.label(RichText::new(text).small());
            });
            if state.finishing {
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                return;
            }
            if let Some(left) = state.seconds_left(now) {
                ui.label(RichText::new(google::countdown(left)).small());
            }
            if widgets::button(ui, Kind::Secondary, Some(Icon::Close), "Hủy", 28.0).clicked() {
                action = Some(ReconnectAction::Cancel);
            }
            ui.ctx().request_repaint_after(Duration::from_secs(1));
            return;
        }
        ui.label(RichText::new(google::RECONNECT_HINT).small());
        let error = state.error_for(Purpose::Reconnect(view.record.id));
        if let Some(error) = error {
            ui.label(RichText::new(error).small().color(Palette::get(ui).tone(Tone::Bad).1));
        }
        let idle = state.waiting().is_none();
        let label = if error.is_some() { google::RETRY } else { google::RECONNECT };
        let button =
            ui.add_enabled_ui(idle, |ui| widgets::button(ui, Kind::Primary, Some(Icon::ExternalLink), label, 28.0));
        if button.inner.clicked() {
            action = Some(ReconnectAction::Start);
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use vietmail_core_types::{AccountRecord, EmailAddress};

    use super::*;

    #[test]
    fn a_new_try_makes_the_earlier_one_stale() {
        let mut state = SignInState::default();
        let now = Instant::now();
        let first = state.start(Purpose::Add, now);
        assert_eq!(state.waiting(), Some(Purpose::Add));
        assert_eq!(state.seconds_left(now), Some(300));
        let second = state.start(Purpose::Add, now);
        assert_ne!(first, second);
        assert_eq!(state.settle(first), None, "the replaced try's reply is ignored");
        assert_eq!(state.waiting(), Some(Purpose::Add), "and the new try still waits");
        assert_eq!(state.settle(second), Some(Purpose::Add));
        assert_eq!(state.waiting(), None);
        assert_eq!(state.settle(second), None, "a reply counts once");
    }

    #[test]
    fn a_cancelled_try_cannot_finish_or_fail_the_screen_and_a_retry_clears_the_error() {
        let mut state = SignInState::default();
        let account = AccountId::new();
        let attempt = state.start(Purpose::Reconnect(account), Instant::now());
        assert_eq!(state.cancel(), Some(Purpose::Reconnect(account)));
        assert_eq!(state.waiting(), None);
        assert_eq!(state.settle(attempt), None);
        state.fail(Purpose::Reconnect(account), "Hết thời gian".into());
        assert_eq!(state.error_for(Purpose::Reconnect(account)), Some("Hết thời gian"));
        let retry = state.start(Purpose::Reconnect(account), Instant::now());
        assert!(retry > attempt && state.error_for(Purpose::Reconnect(account)).is_none());
    }

    #[test]
    fn an_error_shows_only_where_its_try_started() {
        let mut state = SignInState::default();
        let (one, other) = (AccountId::new(), AccountId::new());
        state.fail(Purpose::Reconnect(one), "Sai tài khoản".into());
        assert_eq!(state.error_for(Purpose::Reconnect(one)), Some("Sai tài khoản"));
        assert_eq!(state.error_for(Purpose::Reconnect(other)), None, "not under another account");
        assert_eq!(state.error_for(Purpose::Add), None, "not on the first-run screen");
        state.fail(Purpose::Add, "Mất mạng".into());
        assert_eq!(state.error_for(Purpose::Add), Some("Mất mạng"));
        assert_eq!(state.error_for(Purpose::Reconnect(one)), None, "the newest failure replaces the older");
    }

    #[test]
    fn reconnect_is_offered_for_an_unconnected_gmail_account_only() {
        let view = |provider, status| AccountView {
            record: AccountRecord::new(EmailAddress::new("an@gmail.com"), provider),
            status,
            unread: 0,
        };
        assert!(can_reconnect(&view(ProviderKind::Gmail, AccountStatus::AuthRequired)));
        assert!(can_reconnect(&view(ProviderKind::Gmail, AccountStatus::Offline)));
        assert!(!can_reconnect(&view(ProviderKind::Gmail, AccountStatus::Active)));
        assert!(!can_reconnect(&view(ProviderKind::GenericImap, AccountStatus::AuthRequired)));
        assert!(!can_reconnect(&view(ProviderKind::Outlook, AccountStatus::Offline)));
    }

    #[test]
    fn sign_in_errors_say_what_to_do_next() {
        let wrong = ErrorCode::InvalidInput { field: InputField::Account };
        let text = error_text(&wrong, Some("an@gmail.com"));
        assert!(text.contains("an@gmail.com") && text.contains("không bị thay đổi"), "{text}");
        let unavailable = error_text(&ErrorCode::InvalidInput { field: InputField::Server }, None);
        assert!(unavailable.contains("mật khẩu ứng dụng"));
        assert!(!unavailable.contains("đóng gói"));
        let denied = ErrorCode::OAuthFailed { reason: OAuthFailure::AccessDenied };
        assert!(error_text(&denied, None).contains("Thử lại"));
        let browser = ErrorCode::PlatformFailure { service: PlatformService::Browser };
        assert!(error_text(&browser, None).contains("trình duyệt"));
        assert!(error_text(&ErrorCode::NetworkUnavailable, None).contains("mạng"));
        let timed_out = ErrorCode::OAuthFailed { reason: OAuthFailure::TimedOut };
        assert_eq!(error_text(&timed_out, None), texts::error(&timed_out));
        for text in [error_text(&denied, None), error_text(&wrong, None), google::NOT_PACKAGED.to_owned()] {
            assert!(!text.contains("JSON") && !text.contains("Client ID"), "no set-up asked of the user: {text}");
        }
    }
}
