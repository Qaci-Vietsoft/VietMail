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
}

impl Default for Prefs {
    fn default() -> Self {
        Self { theme: Theme::default(), pane: Pane::default(), density: Density::default(), conversations: true }
    }
}

impl Prefs {
    /// The preferences file of a data directory.
    #[must_use]
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(FILE_NAME)
    }

    /// The saved preferences, or the defaults when there are none or the file is unreadable.
    #[must_use]
    pub fn load(data_dir: &Path) -> Self {
        std::fs::read(Self::path(data_dir)).ok().map_or_else(Self::default, |bytes| Self::parse(&bytes))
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn preferences_round_trip_through_the_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let prefs = Prefs { theme: Theme::Dark, pane: Pane::Bottom, density: Density::Compact, conversations: false };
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
        assert_eq!((defaults.pane, defaults.density, defaults.conversations), (Pane::Right, Density::Comfortable, true));
    }

    #[test]
    fn missing_fields_keep_their_defaults() {
        let prefs = Prefs::parse(br#"{"theme":"dark"}"#);
        assert_eq!(prefs, Prefs { theme: Theme::Dark, ..Prefs::default() });
        assert!(prefs.conversations, "old prefs without conversations default to true");
    }

    #[test]
    fn old_prefs_with_removed_undo_send_seconds_still_load() {
        let legacy = br#"{"theme":"dark","undo_send_seconds":20,"pane":"bottom","density":"compact"}"#;
        let prefs = Prefs::parse(legacy);
        assert_eq!(
            prefs,
            Prefs { theme: Theme::Dark, pane: Pane::Bottom, density: Density::Compact, conversations: true }
        );

        // Out-of-range or unexpected legacy values are also ignored without failing the file.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(Prefs::path(dir.path()), br#"{"theme":"dark","undo_send_seconds":600}"#).unwrap();
        assert_eq!(Prefs::load(dir.path()), Prefs { theme: Theme::Dark, ..Prefs::default() });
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
}
