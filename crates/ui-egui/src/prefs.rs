//! The window's own preferences (theme, reading pane, list density), kept in
//! `<data_dir>/ui-prefs.json`. They belong to this machine, not to an account: nothing here goes
//! through the engine.
//!
//! Reading never fails: a missing, unreadable or corrupt file gives the defaults, and fields
//! removed by newer builds (such as the former `undo_send_seconds`) are ignored. Writing goes
//! through a temporary file renamed over the old one, so a crash mid-write leaves the previous
//! preferences intact.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vietmail_engine::ThreadSort;

/// The file name inside the data directory.
pub const FILE_NAME: &str = "ui-prefs.json";

/// Light or dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// As in the design.
    #[default]
    Light,
    Dark,
}

/// Where the reading pane sits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    #[default]
    Right,
    Bottom,
    Off,
}

/// How tall the conversation list rows are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}

/// Which inbox tab the list opens on (decision 8.3: Ưu tiên for new profiles).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxTab {
    /// Ưu tiên: the default of a new profile.
    #[default]
    Focused,
    /// Khác.
    Other,
    /// Tất cả: what every profile saw before the tab was remembered.
    All,
}

impl InboxTab {
    /// The tab of a profile whose saved preferences predate this field: it keeps "Tất cả".
    fn legacy() -> Self {
        Self::All
    }

    /// The list filter the tab stands for (`None`: every message).
    #[must_use]
    pub fn focus(self) -> Option<vietmail_model::Focus> {
        match self {
            Self::Focused => Some(vietmail_model::Focus::Focused),
            Self::Other => Some(vietmail_model::Focus::Other),
            Self::All => None,
        }
    }

    /// The tab showing `focus`.
    #[must_use]
    pub fn from_focus(focus: Option<vietmail_model::Focus>) -> Self {
        match focus {
            Some(vietmail_model::Focus::Focused) => Self::Focused,
            Some(vietmail_model::Focus::Other) => Self::Other,
            None => Self::All,
        }
    }
}

/// Everything the window remembers between runs. Missing fields take their defaults and unknown
/// fields from older builds (e.g. `undo_send_seconds`) are ignored, so saved files always load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub theme: Theme,
    pub pane: Pane,
    pub density: Density,
    /// Group messages by conversation in the list (on by default).
    pub conversations: bool,
    /// The inbox tab last shown. Missing from an older file: "Tất cả", as that profile had.
    #[serde(default = "InboxTab::legacy")]
    pub inbox_tab: InboxTab,
    /// Hiển thị › Sắp xếp. Missing from an older file: "Mới nhất trước".
    pub sort: ThreadSort,
    /// Hiển thị › Thư ghim lên đầu (on by default, also for an older file).
    pub pinned_first: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            pane: Pane::default(),
            density: Density::default(),
            conversations: true,
            inbox_tab: InboxTab::default(),
            sort: ThreadSort::DateDesc,
            pinned_first: true,
        }
    }
}

impl Prefs {
    /// The preferences file of a data directory.
    #[must_use]
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(FILE_NAME)
    }

    /// The saved preferences, or the defaults when there are none or the file is unreadable.
    ///
    /// Without a preferences file, a profile that already has accounts (`servers.json`, written
    /// by v0.1.0 which saved preferences only once changed) keeps the "Tất cả" tab it had; only
    /// a new profile opens on "Ưu tiên".
    #[must_use]
    pub fn load(data_dir: &Path) -> Self {
        std::fs::read(Self::path(data_dir)).ok().map_or_else(
            || {
                if data_dir.join(vietmail_host::SERVERS_FILE).exists() {
                    Self { inbox_tab: InboxTab::legacy(), ..Self::default() }
                } else {
                    Self::default()
                }
            },
            |bytes| Self::parse(&bytes),
        )
    }

    /// Whether the preferences file exists (a first run has none until it is written).
    #[must_use]
    pub fn saved(data_dir: &Path) -> bool {
        Self::path(data_dir).exists()
    }

    /// Preferences from the file's bytes: corrupt JSON gives the defaults, unknown fields are
    /// ignored.
    #[must_use]
    pub fn parse(bytes: &[u8]) -> Self {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    #[must_use]
    pub fn dark(&self) -> bool {
        self.theme == Theme::Dark
    }

    /// Writes the preferences atomically (temporary file, then rename over the old one).
    ///
    /// # Errors
    /// The file-system error when the data directory cannot be written.
    pub fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let target = Self::path(data_dir);
        let temp = data_dir.join(format!("{FILE_NAME}.tmp"));
        std::fs::write(&temp, json)?;
        std::fs::rename(&temp, &target).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    }
}

/// The sending preferences, kept in `<data_dir>/send-prefs.json` beside [`Prefs`] (same rules:
/// a missing or corrupt file gives the defaults, writes are atomic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendPrefs {
    /// How long "Hoàn tác" holds a sent message, in seconds (5–30). Not the former
    /// `undo_send_seconds` of `ui-prefs.json`, which stays ignored.
    pub undo_send_delay: u32,
}

impl Default for SendPrefs {
    fn default() -> Self {
        Self { undo_send_delay: SendPrefs::UNDO_MIN }
    }
}

impl SendPrefs {
    /// The file name inside the data directory.
    pub const FILE_NAME: &'static str = "send-prefs.json";
    /// The shortest and longest undo-send delay (the engine's own bounds).
    pub const UNDO_MIN: u32 = 5;
    pub const UNDO_MAX: u32 = 30;

    #[must_use]
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(Self::FILE_NAME)
    }

    /// The saved sending preferences; a value out of range gives the default.
    #[must_use]
    pub fn load(data_dir: &Path) -> Self {
        let prefs: Self =
            std::fs::read(Self::path(data_dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if (Self::UNDO_MIN..=Self::UNDO_MAX).contains(&prefs.undo_send_delay) { prefs } else { Self::default() }
    }

    /// Writes the file atomically (temporary file, then rename over the old one).
    ///
    /// # Errors
    /// The file-system error when the data directory cannot be written.
    pub fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let temp = data_dir.join(format!("{}.tmp", Self::FILE_NAME));
        std::fs::write(&temp, json)?;
        std::fs::rename(&temp, Self::path(data_dir)).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn preferences_round_trip_through_the_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let prefs = Prefs {
            theme: Theme::Dark,
            pane: Pane::Bottom,
            density: Density::Compact,
            conversations: false,
            inbox_tab: InboxTab::Other,
            sort: ThreadSort::Subject,
            pinned_first: false,
        };
        prefs.save(dir.path()).unwrap();
        assert_eq!(Prefs::load(dir.path()), prefs);
        assert!(!dir.path().join("ui-prefs.json.tmp").exists(), "the temporary file is renamed away");
        let raw = std::fs::read_to_string(Prefs::path(dir.path())).unwrap();
        assert!(!raw.contains("undo_send_seconds"), "removed field is not written: {raw}");
        // Saving again replaces the file.
        let lighter = Prefs { theme: Theme::Light, ..prefs };
        lighter.save(dir.path()).unwrap();
        assert_eq!(Prefs::load(dir.path()), lighter);
    }

    #[test]
    fn a_missing_or_corrupt_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Prefs::load(dir.path()), Prefs::default());
        std::fs::write(Prefs::path(dir.path()), b"{ \"theme\": \"dark\", ").unwrap();
        assert_eq!(Prefs::load(dir.path()), Prefs::default());
        assert_eq!(Prefs::parse(b"\xFF\xFE not json"), Prefs::default());
        assert_eq!(Prefs::parse(br#"{"theme":"purple"}"#), Prefs::default(), "an unknown value is not guessed");
        let defaults = Prefs::default();
        assert_eq!(defaults.theme, Theme::Light);
        assert_eq!(
            (defaults.pane, defaults.density, defaults.conversations),
            (Pane::Right, Density::Comfortable, true)
        );
    }

    #[test]
    fn missing_fields_keep_their_defaults() {
        let prefs = Prefs::parse(br#"{"theme":"dark"}"#);
        assert_eq!(prefs, Prefs { theme: Theme::Dark, inbox_tab: InboxTab::All, ..Prefs::default() });
        assert!(prefs.conversations, "old prefs without conversations default to true");
    }

    #[test]
    fn old_prefs_with_removed_undo_send_seconds_still_load() {
        let legacy = br#"{"theme":"dark","undo_send_seconds":20,"pane":"bottom","density":"compact"}"#;
        let prefs = Prefs::parse(legacy);
        assert_eq!(
            prefs,
            Prefs {
                theme: Theme::Dark,
                pane: Pane::Bottom,
                density: Density::Compact,
                conversations: true,
                inbox_tab: InboxTab::All,
                sort: ThreadSort::DateDesc,
                pinned_first: true,
            }
        );

        // Out-of-range or unexpected legacy values are also ignored without failing the file.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(Prefs::path(dir.path()), br#"{"theme":"dark","undo_send_seconds":600}"#).unwrap();
        assert_eq!(Prefs::load(dir.path()), Prefs { theme: Theme::Dark, inbox_tab: InboxTab::All, ..Prefs::default() });
    }

    #[test]
    fn sort_order_and_pinned_first_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        for sort in [ThreadSort::DateDesc, ThreadSort::DateAsc, ThreadSort::Sender, ThreadSort::Subject] {
            for pinned_first in [true, false] {
                let prefs = Prefs { sort, pinned_first, ..Prefs::default() };
                prefs.save(dir.path()).unwrap();
                assert_eq!(Prefs::load(dir.path()), prefs);
            }
        }
    }

    #[test]
    fn an_older_file_without_sort_or_pinned_first_keeps_todays_defaults() {
        // Written before Sắp xếp and Thư ghim lên đầu were saved.
        let dir = tempfile::tempdir().unwrap();
        let old = br#"{"theme":"dark","pane":"bottom","density":"compact","conversations":false,"inbox_tab":"other"}"#;
        std::fs::write(Prefs::path(dir.path()), old).unwrap();
        let prefs = Prefs::load(dir.path());
        assert_eq!((prefs.sort, prefs.pinned_first), (ThreadSort::DateDesc, true));
        assert_eq!((prefs.theme, prefs.inbox_tab, prefs.conversations), (Theme::Dark, InboxTab::Other, false));
    }

    #[test]
    fn conversations_off_survives_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let prefs = Prefs { conversations: false, ..Prefs::default() };
        prefs.save(dir.path()).unwrap();
        let loaded = Prefs::load(dir.path());
        assert!(!loaded.conversations);
        assert_eq!(loaded, prefs);
    }

    #[test]
    fn a_new_profile_opens_on_the_focused_tab() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!Prefs::saved(dir.path()));
        let prefs = Prefs::load(dir.path());
        assert_eq!(prefs.inbox_tab, InboxTab::Focused);
        assert_eq!(prefs.inbox_tab.focus(), Some(vietmail_model::Focus::Focused));
        prefs.save(dir.path()).unwrap();
        assert!(Prefs::saved(dir.path()));
        assert_eq!(Prefs::load(dir.path()).inbox_tab, InboxTab::Focused, "the first save records the tab");
    }

    #[test]
    fn an_existing_profile_keeps_its_tab() {
        // v0.1.0 with accounts but no preferences file (it was only written once changed).
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(vietmail_host::SERVERS_FILE), b"{}").unwrap();
        assert_eq!(Prefs::load(dir.path()).inbox_tab, InboxTab::All);
        // A preferences file from v0.1.0, without the field.
        std::fs::write(Prefs::path(dir.path()), br#"{"theme":"light","conversations":true}"#).unwrap();
        assert_eq!(Prefs::load(dir.path()).inbox_tab, InboxTab::All);
        // A saved choice wins over both.
        for tab in [InboxTab::Focused, InboxTab::Other, InboxTab::All] {
            Prefs { inbox_tab: tab, ..Prefs::default() }.save(dir.path()).unwrap();
            assert_eq!(Prefs::load(dir.path()).inbox_tab, tab);
            assert_eq!(InboxTab::from_focus(tab.focus()), tab);
        }
    }

    #[test]
    fn the_undo_send_delay_survives_a_restart_and_bad_values_give_five_seconds() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(SendPrefs::load(dir.path()).undo_send_delay, 5, "a new profile: 5 s");
        for secs in [5, 30] {
            SendPrefs { undo_send_delay: secs }.save(dir.path()).unwrap();
            assert_eq!(SendPrefs::load(dir.path()).undo_send_delay, secs);
        }
        assert!(!dir.path().join("send-prefs.json.tmp").exists());
        for raw in [&br#"{"undo_send_delay":600}"#[..], br#"{"undo_send_delay":0}"#, b"{ broken"] {
            std::fs::write(SendPrefs::path(dir.path()), raw).unwrap();
            assert_eq!(SendPrefs::load(dir.path()), SendPrefs::default());
        }
        // The window preferences are a separate file: saving them keeps the delay.
        SendPrefs { undo_send_delay: 20 }.save(dir.path()).unwrap();
        Prefs::default().save(dir.path()).unwrap();
        assert_eq!(SendPrefs::load(dir.path()).undo_send_delay, 20);
    }
}
