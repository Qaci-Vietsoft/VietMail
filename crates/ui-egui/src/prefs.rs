//! The window's own preferences (theme, undo-send delay, reading pane, list density), kept in
//! `<data_dir>/ui-prefs.json`. They belong to this machine, not to an account: nothing here goes
//! through the engine.
//!
//! Reading never fails: a missing, unreadable or corrupt file gives the defaults, and a delay
//! outside 5–30 s is brought back inside. Writing goes through a temporary file renamed over the
//! old one, so a crash mid-write leaves the previous preferences intact.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The file name inside the data directory.
pub const FILE_NAME: &str = "ui-prefs.json";

/// Shortest and longest undo-send window the engine accepts (VS-FEAT-01: "5–30 giây").
pub const MIN_UNDO_SECONDS: u32 = 5;
pub const MAX_UNDO_SECONDS: u32 = 30;
/// The undo-send window of a fresh install.
pub const DEFAULT_UNDO_SECONDS: u32 = 10;
/// The delays offered in Cài đặt › Chung.
pub const UNDO_CHOICES: [u32; 4] = [5, 10, 20, 30];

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

/// Everything the window remembers between runs. A field missing from the file takes its
/// default, so files written by older builds still load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub theme: Theme,
    /// Seconds a sent message waits in Hộp thư đi, during which "Hoàn tác" brings it back.
    pub undo_send_seconds: u32,
    pub pane: Pane,
    pub density: Density,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: Theme::Light,
            undo_send_seconds: DEFAULT_UNDO_SECONDS,
            pane: Pane::Right,
            density: Density::Comfortable,
        }
    }
}

/// `seconds` brought inside the window the engine accepts.
#[must_use]
pub fn clamp_undo(seconds: u32) -> u32 {
    seconds.clamp(MIN_UNDO_SECONDS, MAX_UNDO_SECONDS)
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

    /// Preferences from the file's bytes: corrupt JSON gives the defaults, values are clamped.
    #[must_use]
    pub fn parse(bytes: &[u8]) -> Self {
        let prefs: Self = serde_json::from_slice(bytes).unwrap_or_default();
        prefs.normalized()
    }

    /// The same preferences with every value inside its bounds.
    #[must_use]
    pub fn normalized(self) -> Self {
        Self { undo_send_seconds: clamp_undo(self.undo_send_seconds), ..self }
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
        let json = serde_json::to_vec_pretty(&self.normalized()).map_err(std::io::Error::other)?;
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
        let prefs = Prefs { theme: Theme::Dark, undo_send_seconds: 20, pane: Pane::Bottom, density: Density::Compact };
        prefs.save(dir.path()).unwrap();
        assert_eq!(Prefs::load(dir.path()), prefs);
        assert!(!dir.path().join("ui-prefs.json.tmp").exists(), "the temporary file is renamed away");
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
        assert_eq!((defaults.theme, defaults.undo_send_seconds), (Theme::Light, 10));
        assert_eq!((defaults.pane, defaults.density), (Pane::Right, Density::Comfortable));
    }

    #[test]
    fn missing_fields_keep_their_defaults() {
        let prefs = Prefs::parse(br#"{"theme":"dark"}"#);
        assert_eq!(prefs, Prefs { theme: Theme::Dark, ..Prefs::default() });
    }

    #[test]
    fn the_undo_delay_stays_within_five_to_thirty_seconds() {
        assert_eq!(clamp_undo(0), 5);
        assert_eq!(clamp_undo(4), 5);
        assert_eq!(clamp_undo(5), 5);
        assert_eq!(clamp_undo(17), 17);
        assert_eq!(clamp_undo(30), 30);
        assert_eq!(clamp_undo(31), 30);
        assert_eq!(clamp_undo(u32::MAX), 30);
        assert_eq!(Prefs::parse(br#"{"undo_send_seconds":2}"#).undo_send_seconds, 5);
        assert_eq!(Prefs::parse(br#"{"undo_send_seconds":600}"#).undo_send_seconds, 30);
        // An out-of-range value is never written either.
        let dir = tempfile::tempdir().unwrap();
        Prefs { undo_send_seconds: 99, ..Prefs::default() }.save(dir.path()).unwrap();
        assert_eq!(Prefs::load(dir.path()).undo_send_seconds, 30);
        assert!(UNDO_CHOICES.iter().all(|s| clamp_undo(*s) == *s), "every offered delay is valid");
    }
}
