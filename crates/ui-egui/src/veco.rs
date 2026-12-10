//! The V-Launcher (F-Eco) session as the window shows it: a V-Eco user pill in the header when
//! signed in, and a status line in Cài đặt › Chung otherwise.
//!
//! The desktop opens the mailbox from local storage at once (`Host::open_without_feco`) and only
//! then exchanges the launch code (`Host::connect_feco`) on the engine runtime: the header shows
//! [`VecoState::Connecting`] meanwhile, then the settled answer ([`VecoState::from_status`]).
//! A failed exchange never blocks the mailbox: VietMail runs standalone.

use eframe::egui::{self, Color32, FontId, Rect, Sense, Ui, Vec2, vec2};
use vietmail_host::feco::{FecoIdentity, FecoSessionStatus};

use crate::icons::{self, Icon};
use crate::texts;
use crate::theme::{self, Palette, Tone};
use crate::widgets;

/// The V-Launcher environment variable carrying the one-time launch code.
pub const LAUNCH_CODE_VAR: &str = "FECO_LAUNCH_CODE";

/// The signed-in V-Eco user, as `/v1/me` described them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VecoUser {
    /// What the pill shows: the name, else the email, else the account id.
    pub display_name: String,
    pub email: Option<String>,
    /// The V-Eco account id (`sub`).
    pub account: String,
}

impl VecoUser {
    #[must_use]
    pub fn of(identity: &FecoIdentity) -> Self {
        let clean = |v: &Option<String>| v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let email = clean(&identity.email);
        let display_name =
            clean(&identity.name).or_else(|| email.clone()).unwrap_or_else(|| identity.sub.trim().to_owned());
        Self { display_name, email, account: identity.sub.trim().to_owned() }
    }

    /// The avatar letters ("Nguyễn Minh Anh" → "MA").
    #[must_use]
    pub fn initials(&self) -> String {
        widgets::initials(&self.display_name)
    }
}

/// Where the V-Launcher sign-in stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VecoState {
    /// Opened without V-Launcher (`Chế độ độc lập`).
    Standalone,
    /// Launched by V-Launcher; the launch code is being exchanged.
    Connecting,
    SignedIn(VecoUser),
    /// Launched by V-Launcher but the sign-in failed: running standalone. Holds the reason.
    Failed(String),
}

impl VecoState {
    /// The state at start-up, before the host answered: connecting when V-Launcher passed a
    /// launch code (`FECO_LAUNCH_CODE`), standalone otherwise.
    #[must_use]
    pub fn at_launch(read: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let launched = read(LAUNCH_CODE_VAR).is_some_and(|code| !code.to_string_lossy().trim().is_empty());
        if launched { Self::Connecting } else { Self::Standalone }
    }

    /// The host's answer (`Host::connect_feco` / `Host::feco_status`): a session, a standalone
    /// launch, or why the sign-in failed; still connecting while it is pending.
    #[must_use]
    pub fn from_status(status: &FecoSessionStatus) -> Self {
        match status {
            FecoSessionStatus::Pending => Self::Connecting,
            FecoSessionStatus::Standalone => Self::Standalone,
            FecoSessionStatus::SignedIn(identity) => Self::SignedIn(VecoUser::of(identity)),
            FecoSessionStatus::Failed(e) => Self::Failed(texts::feco_error(e)),
        }
    }

    /// The toast to show when the state moves from `self` to `next`: only a launcher sign-in
    /// that failed while the mailbox was already open is worth interrupting for.
    #[must_use]
    pub fn transition_note(&self, next: &Self) -> Option<&'static str> {
        (matches!(next, Self::Failed(_)) && !matches!(self, Self::Failed(_)))
            .then_some("Không kết nối được V-Eco — đang chạy độc lập.")
    }

    /// The header pill: initials, name and its tooltip, only while connecting or signed in.
    #[must_use]
    pub fn pill(&self) -> Option<(String, String, String)> {
        match self {
            Self::SignedIn(user) => {
                let mut tip = format!("Tài khoản V-Eco: {}", user.display_name);
                if let Some(email) = user.email.as_deref().filter(|e| *e != user.display_name) {
                    tip.push_str(&format!(" <{email}>"));
                }
                tip.push_str("\nChế độ: đăng nhập qua V-Launcher");
                Some((user.initials(), user.display_name.clone(), tip))
            }
            Self::Connecting => {
                Some(("V".into(), "Đang kết nối V-Eco…".into(), "Đang đăng nhập bằng phiên V-Launcher.".into()))
            }
            Self::Standalone | Self::Failed(_) => None,
        }
    }

    /// The line in Cài đặt › Chung: its tone, the badge and the sentence.
    #[must_use]
    pub fn status(&self) -> (Tone, &'static str, String) {
        match self {
            Self::Standalone => (
                Tone::Info,
                "Chế độ độc lập",
                "VietMail đang chạy độc lập (không mở từ V-Launcher). Mọi tính năng thư vẫn hoạt động bình thường."
                    .into(),
            ),
            Self::Connecting => (Tone::Wait, "Đang kết nối", "Đang đăng nhập V-Eco bằng phiên V-Launcher…".into()),
            Self::SignedIn(user) => {
                let email = user.email.as_deref().map(|e| format!(" ({e})")).unwrap_or_default();
                (Tone::Ok, "Đã kết nối", format!("Đã đăng nhập V-Eco: {}{email}, qua V-Launcher.", user.display_name))
            }
            Self::Failed(reason) => {
                (Tone::Bad, "Không kết nối được", format!("Không kết nối được V-Eco — đang chạy độc lập. {reason}"))
            }
        }
    }
}

/// Draws the header pill (rounded, brand tint, initials avatar and the name cut to
/// `max_name_width`); nothing when there is no session to show.
pub fn header_pill(ui: &mut Ui, state: &VecoState, max_name_width: f32) -> Option<egui::Response> {
    let (initials, name, tip) = state.pill()?;
    let p = Palette::get(ui);
    let (bg, fg) = p.tone(Tone::Brand);
    let font = FontId::new(theme::SIZE_SMALL, theme::bold_family());
    let galley = widgets::one_line(ui, &name, font, fg, max_name_width.max(40.0));
    let avatar = 20.0;
    let size = vec2(4.0 + avatar + 6.0 + galley.size().x + 10.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, theme::radius(theme::R_PILL), bg);
        let dot =
            Rect::from_center_size(egui::pos2(rect.left() + 4.0 + avatar / 2.0, rect.center().y), Vec2::splat(avatar));
        if matches!(state, VecoState::Connecting) {
            painter.circle_filled(dot.center(), avatar / 2.0, p.card);
            icons::paint(painter, dot.shrink(4.0), Icon::Refresh, fg);
        } else {
            painter.circle_filled(dot.center(), avatar / 2.0, widgets::color_for(&name));
            let letters = painter.layout_no_wrap(initials, FontId::new(9.5, theme::bold_family()), Color32::WHITE);
            painter.galley(dot.center() - letters.size() / 2.0, letters, Color32::WHITE);
        }
        painter.galley(egui::pos2(dot.right() + 6.0, rect.center().y - galley.size().y / 2.0), galley, fg);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
    Some(response.on_hover_text(tip))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use vietmail_core_types::ErrorCode;
    use vietmail_host::feco::FecoError;

    use super::*;

    fn signed_in(identity: FecoIdentity) -> VecoState {
        VecoState::from_status(&FecoSessionStatus::SignedIn(identity))
    }

    fn identity(name: Option<&str>, email: Option<&str>) -> FecoIdentity {
        FecoIdentity {
            sub: "u-42".into(),
            name: name.map(str::to_owned),
            picture: None,
            email: email.map(str::to_owned),
            email_verified: Some(true),
            locale: Some("vi-VN".into()),
            zoneinfo: None,
            phone_number: None,
        }
    }

    #[test]
    fn a_launch_code_means_connecting_and_none_means_standalone() {
        let launch = |code: Option<&'static str>| {
            VecoState::at_launch(|key: &str| (key == LAUNCH_CODE_VAR).then(|| code.map(OsString::from)).flatten())
        };
        assert_eq!(launch(Some("abc")), VecoState::Connecting);
        assert_eq!(launch(None), VecoState::Standalone);
        assert_eq!(launch(Some("  ")), VecoState::Standalone);
    }

    #[test]
    fn the_host_answer_settles_the_state() {
        let signed = signed_in(identity(Some("Nguyễn Minh Anh"), Some("anh@vietsoft.vn")));
        let VecoState::SignedIn(user) = &signed else { panic!("{signed:?}") };
        assert_eq!(
            (user.display_name.as_str(), user.initials().as_str(), user.account.as_str()),
            ("Nguyễn Minh Anh", "MA", "u-42")
        );
        assert_eq!(VecoState::from_status(&FecoSessionStatus::Standalone), VecoState::Standalone);
        assert_eq!(VecoState::from_status(&FecoSessionStatus::Pending), VecoState::Connecting);
        let failed =
            VecoState::from_status(&FecoSessionStatus::Failed(FecoError::Network(ErrorCode::NetworkUnavailable)));
        assert!(matches!(&failed, VecoState::Failed(why) if why == &texts::error(&ErrorCode::NetworkUnavailable)));
    }

    #[test]
    fn the_header_pill_moves_live_from_connecting_to_the_settled_state() {
        let connecting = VecoState::at_launch(|key| (key == LAUNCH_CODE_VAR).then(|| OsString::from("code")));
        assert_eq!(connecting.pill().map(|p| p.1), Some("Đang kết nối V-Eco…".to_owned()));

        let signed = signed_in(identity(Some("Phạm Thu"), None));
        assert_eq!(connecting.transition_note(&signed), None);
        assert_eq!(signed.pill().map(|p| p.1), Some("Phạm Thu".to_owned()));

        let failed = VecoState::from_status(&FecoSessionStatus::Failed(FecoError::InvalidCode));
        assert_eq!(connecting.transition_note(&failed), Some("Không kết nối được V-Eco — đang chạy độc lập."));
        assert_eq!(failed.transition_note(&failed), None, "told once");
        assert_eq!(failed.pill(), None);
        assert_eq!(connecting.transition_note(&VecoState::Standalone), None);
    }

    #[test]
    fn a_user_without_a_name_is_shown_by_email_then_by_id() {
        assert_eq!(VecoUser::of(&identity(None, Some("an.nguyen@vietsoft.vn"))).display_name, "an.nguyen@vietsoft.vn");
        assert_eq!(VecoUser::of(&identity(Some(" "), None)).display_name, "u-42");
    }

    #[test]
    fn only_a_session_shows_the_header_pill() {
        let signed = signed_in(identity(Some("Trần Bình"), Some("binh@vietsoft.vn")));
        let (initials, name, tip) = signed.pill().unwrap();
        assert_eq!((initials.as_str(), name.as_str()), ("TB", "Trần Bình"));
        assert!(tip.contains("binh@vietsoft.vn") && tip.contains("V-Launcher"));
        assert!(VecoState::Connecting.pill().is_some());
        assert_eq!(VecoState::Standalone.pill(), None);
        assert_eq!(VecoState::Failed("x".into()).pill(), None);
    }

    #[test]
    fn settings_say_whether_vietmail_runs_standalone() {
        assert_eq!(VecoState::Standalone.status().1, "Chế độ độc lập");
        assert_eq!(VecoState::Connecting.status().0, Tone::Wait);
        let (tone, _, text) = VecoState::Failed(texts::feco_error(&FecoError::InvalidCode)).status();
        assert_eq!(tone, Tone::Bad);
        assert!(text.starts_with("Không kết nối được V-Eco — đang chạy độc lập."));
        let signed = signed_in(identity(Some("Lê Hoa"), Some("hoa@vietsoft.vn")));
        assert_eq!(signed.status().2, "Đã đăng nhập V-Eco: Lê Hoa (hoa@vietsoft.vn), qua V-Launcher.");
    }

    #[test]
    fn the_brand_tint_keeps_wcag_aa_contrast_in_both_themes() {
        for dark in [false, true] {
            let p = Palette::of(dark);
            let (bg, fg) = p.tone(Tone::Brand);
            assert!(theme::contrast(fg, bg) >= 4.5, "dark={dark}");
            for tone in [Tone::Ok, Tone::Wait, Tone::Bad, Tone::Info] {
                let (bg, fg) = p.tone(tone);
                assert!(theme::contrast(fg, bg) >= 4.5, "{tone:?} dark={dark}");
            }
        }
    }
}
