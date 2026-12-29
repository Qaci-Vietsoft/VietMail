//! The VietSoft integrations configured beside the store, as Cài đặt › Tích hợp shows them:
//! VietCalendar (`calendar-bridge.json`), the `vs-proof-vi` spell checker (`spell-checker.json`)
//! and the VietSoft Suite applications (installed by V-Launcher, or named in `suite-apps.json`).
//!
//! Read-only: the host reads the files when VietMail opens, so a change to them takes effect at
//! the next start. Detection only reads files: it never starts a program.

use std::path::{Path, PathBuf};

use vietmail_core_types::SuiteApp;
use vietmail_host::{
    CALENDAR_BRIDGE_FILE, CalendarBridgeConfig, CalendarTarget, ProcessSpellChecker, ProcessSuiteLauncher,
    SPELL_CHECKER_FILE, SUITE_APPS_FILE,
};
use vietmail_ports::SuiteAppLauncher;

use crate::icons::Icon;
use crate::theme::Tone;

/// Which integration a card is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationKind {
    Calendar,
    SpellChecker,
    Suite,
}

impl IntegrationKind {
    /// The card title.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Calendar => "VietCalendar",
            Self::SpellChecker => "Kiểm tra chính tả (vs-proof-vi)",
            Self::Suite => "Ứng dụng VietSoft Suite",
        }
    }

    #[must_use]
    pub const fn icon(self) -> Icon {
        match self {
            Self::Calendar => Icon::Calendar,
            Self::SpellChecker => Icon::Check,
            Self::Suite => Icon::File,
        }
    }

    /// What the integration does, shown under the title.
    #[must_use]
    pub const fn purpose(self) -> &'static str {
        match self {
            Self::Calendar => "Lời mời họp bạn trả lời được chuyển sang VietCalendar.",
            Self::SpellChecker => "Soát chính tả tiếng Việt trong thư đang soạn, trên chính máy này.",
            Self::Suite => "Mở tệp đính kèm văn phòng bằng VietWord, VietCell, VietSlide, VietPDF.",
        }
    }

    const fn file(self) -> &'static str {
        match self {
            Self::Calendar => CALENDAR_BRIDGE_FILE,
            Self::SpellChecker => SPELL_CHECKER_FILE,
            Self::Suite => SUITE_APPS_FILE,
        }
    }
}

/// What the configuration file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrationState {
    /// No file: the integration is off.
    NotConfigured,
    /// The file reads. `ready` is false when what it names is not on this machine.
    Configured { ready: bool, detail: String },
    /// The file is there but VietMail cannot use it (it will refuse to open until it is fixed).
    Invalid,
}

/// One integration card: what, where its file lives, and its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Integration {
    pub kind: IntegrationKind,
    /// The configuration file, shown so it can be copied.
    pub path: PathBuf,
    pub state: IntegrationState,
}

impl Integration {
    /// The badge beside the title.
    #[must_use]
    pub const fn badge(&self) -> (&'static str, Tone) {
        match &self.state {
            IntegrationState::NotConfigured => ("Chưa cấu hình", Tone::Info),
            IntegrationState::Configured { ready: true, .. } => ("Đã cấu hình", Tone::Ok),
            IntegrationState::Configured { ready: false, .. } => ("Chưa sẵn sàng", Tone::Wait),
            IntegrationState::Invalid => ("Tệp cấu hình lỗi", Tone::Bad),
        }
    }

    /// The sentence under the purpose.
    #[must_use]
    pub fn summary(&self) -> String {
        match &self.state {
            IntegrationState::NotConfigured if self.kind == IntegrationKind::Suite => {
                "Chưa thấy ứng dụng nào: cài từ V-Launcher.".to_owned()
            }
            IntegrationState::NotConfigured => {
                format!("Chưa có tệp {}: bộ cài VietSoft tạo tệp này khi cài ứng dụng.", self.kind.file())
            }
            IntegrationState::Configured { detail, .. } => detail.clone(),
            IntegrationState::Invalid => format!(
                "Không đọc được {}: sửa hoặc xóa tệp rồi mở lại VietMail (VietMail không mở được khi tệp lỗi).",
                self.kind.file()
            ),
        }
    }
}

/// Reads the three configuration files in `data_dir`.
#[must_use]
pub fn detect(data_dir: &Path) -> Vec<Integration> {
    [IntegrationKind::Calendar, IntegrationKind::SpellChecker, IntegrationKind::Suite]
        .into_iter()
        .map(|kind| {
            let path = data_dir.join(kind.file());
            let state = state_of(kind, data_dir, &path);
            Integration { kind, path, state }
        })
        .collect()
}

fn state_of(kind: IntegrationKind, data_dir: &Path, path: &Path) -> IntegrationState {
    match kind {
        IntegrationKind::Calendar => match CalendarBridgeConfig::load(path) {
            Ok(None) => IntegrationState::NotConfigured,
            Ok(Some(config)) => match config.target() {
                CalendarTarget::Directory(dir) => {
                    let ready = dir.is_dir();
                    let detail = if ready {
                        format!("Chuyển lời mời vào thư mục {}.", dir.display())
                    } else {
                        format!("Chưa có thư mục chuyển giao {}: mở VietCalendar một lần để tạo.", dir.display())
                    };
                    IntegrationState::Configured { ready, detail }
                }
                CalendarTarget::Http { base_url, calendar_id } => {
                    let target =
                        calendar_id.map_or_else(|| "Tự chọn lịch mặc định".to_owned(), |id| format!("Lịch {id}"));
                    let detail = format!("Máy chủ {base_url} · {target}");
                    IntegrationState::Configured { ready: true, detail }
                }
            },
            Err(_) => IntegrationState::Invalid,
        },
        IntegrationKind::SpellChecker => match ProcessSpellChecker::load(path) {
            Ok(None) => IntegrationState::NotConfigured,
            Ok(Some(checker)) => {
                let exe = checker.executable();
                let ready = exe.is_file();
                let detail = if ready {
                    format!("Dùng {}.", exe.display())
                } else {
                    format!("Chưa thấy tệp chạy {}: cài lại vs-proof-vi.", exe.display())
                };
                IntegrationState::Configured { ready, detail }
            }
            Err(_) => IntegrationState::Invalid,
        },
        IntegrationKind::Suite => {
            match ProcessSuiteLauncher::for_data_dir(data_dir) {
                Ok(launcher) => {
                    let installed: Vec<_> = SuiteApp::ALL
                        .into_iter()
                        .filter(|app| launcher.is_installed(*app))
                        .map(SuiteApp::name)
                        .collect();
                    if installed.is_empty() && !path.is_file() {
                        return IntegrationState::NotConfigured;
                    }
                    let detail = if installed.is_empty() {
                        "Chưa tìm thấy tệp chạy của ứng dụng nào trong danh sách.".to_owned()
                    } else {
                        format!("Sẵn sàng {}/{}: {}.", installed.len(), SuiteApp::ALL.len(), installed.join(", "))
                    };
                    IntegrationState::Configured { ready: !installed.is_empty(), detail }
                }
                Err(_) => IntegrationState::Invalid,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_path(path: &Path) -> String {
        serde_json::to_string(&path.display().to_string()).unwrap()
    }

    #[test]
    fn nothing_configured_shows_three_neutral_cards_with_their_paths() {
        let dir = tempfile::tempdir().unwrap();
        let found = detect(dir.path());
        assert_eq!(found.len(), 3);
        for card in &found {
            assert_eq!(card.state, IntegrationState::NotConfigured, "{:?}", card.kind);
            assert_eq!(card.badge(), ("Chưa cấu hình", Tone::Info));
            assert!(card.path.starts_with(dir.path()));
            let expected = if card.kind == IntegrationKind::Suite { "V-Launcher" } else { card.kind.file() };
            assert!(card.summary().contains(expected));
        }
        assert_eq!(found[0].path.file_name().and_then(|n| n.to_str()), Some("calendar-bridge.json"));
        assert_eq!(found[1].path.file_name().and_then(|n| n.to_str()), Some("spell-checker.json"));
        assert_eq!(found[2].path.file_name().and_then(|n| n.to_str()), Some("suite-apps.json"));
    }

    #[test]
    fn configured_files_are_ready_only_when_what_they_name_exists() {
        let dir = tempfile::tempdir().unwrap();
        let drop_dir = dir.path().join("lich");
        let exe = dir.path().join("vs-proof-vi.exe");
        let write = |name: &str, body: String| std::fs::write(dir.path().join(name), body).unwrap();
        write(CALENDAR_BRIDGE_FILE, format!("{{\"drop_dir\": {}}}", json_path(&drop_dir)));
        write(SPELL_CHECKER_FILE, format!("{{\"executable\": {}}}", json_path(&exe)));
        write(SUITE_APPS_FILE, format!("{{\"viet_word\": {}}}", json_path(&dir.path().join("VietWord.exe"))));

        let found = detect(dir.path());
        assert!(found.iter().all(|c| c.badge() == ("Chưa sẵn sàng", Tone::Wait)), "{found:?}");

        std::fs::create_dir(&drop_dir).unwrap();
        std::fs::write(&exe, b"").unwrap();
        std::fs::write(dir.path().join("VietWord.exe"), b"").unwrap();
        let found = detect(dir.path());
        assert!(found.iter().all(|c| c.badge() == ("Đã cấu hình", Tone::Ok)), "{found:?}");
        assert_eq!(found[2].summary(), "Sẵn sàng 1/4: VietWord.");
    }

    #[test]
    fn applications_installed_by_the_launcher_are_ready_without_a_file() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("apps").join("vietpdf").join("1.0");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("VietPDF.exe"), b"").unwrap();
        let state = serde_json::json!({ "apps": { "vietpdf": { "current": { "version": "1.0", "entry": "VietPDF.exe" } } } });
        std::fs::write(root.path().join("state.json"), state.to_string()).unwrap();
        let card = detect(&root.path().join("appdata").join("vietmail")).remove(2);
        assert_eq!(card.badge(), ("Đã cấu hình", Tone::Ok));
        assert_eq!(card.summary(), "Sẵn sàng 1/4: VietPDF.");
    }

    #[test]
    fn an_unreadable_file_is_flagged_not_hidden() {
        let dir = tempfile::tempdir().unwrap();
        for name in [CALENDAR_BRIDGE_FILE, SPELL_CHECKER_FILE, SUITE_APPS_FILE] {
            std::fs::write(dir.path().join(name), "{ không phải json").unwrap();
        }
        for card in detect(dir.path()) {
            assert_eq!(card.state, IntegrationState::Invalid, "{:?}", card.kind);
            assert_eq!(card.badge(), ("Tệp cấu hình lỗi", Tone::Bad));
        }
    }

    #[test]
    fn http_mode_shows_the_server_and_calendar_without_login_details() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CALENDAR_BRIDGE_FILE);
        for (calendar_id, target) in [(None, "Tự chọn lịch mặc định"), (Some("team"), "Lịch team")] {
            let config = serde_json::json!({
                "mode": "http", "base_url": "https://calendar.example",
                "calendar_id": calendar_id, "email": "bridge@calendar.example", "password": "test password",
            });
            std::fs::write(&path, config.to_string()).unwrap();
            let card = detect(dir.path()).remove(0);
            assert_eq!(card.badge(), ("Đã cấu hình", Tone::Ok));
            assert_eq!(card.summary(), format!("Máy chủ https://calendar.example/ · {target}"));
        }
    }
}
