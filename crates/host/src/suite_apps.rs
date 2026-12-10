//! `suite-apps.json`: where the VietSoft Suite applications are installed, and the launcher
//! that starts them on an attachment.
//!
//! The file maps an application to the absolute path of its executable, for example
//! `{ "viet_word": "C:\\Program Files\\VietSoft\\VietWord\\VietWord.exe" }` (written by the Suite
//! installer). An application missing from it, or whose executable is gone, is "not installed".
//! The executable is started directly with the file as its only argument: never through a
//! shell, a script interpreter or a file association.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use vietmail_core_types::{ErrorCode, PlatformService, RequiredCapability, SuiteApp};
use vietmail_ports::SuiteAppLauncher;

/// File (beside the store) naming the Suite executables.
pub const SUITE_APPS_FILE: &str = "suite-apps.json";

/// Starts Suite applications as plain processes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessSuiteLauncher {
    apps: BTreeMap<SuiteApp, PathBuf>,
}

impl ProcessSuiteLauncher {
    /// Reads `suite-apps.json`; a missing file means nothing is installed.
    ///
    /// # Errors
    /// `storage_corrupted` for an unreadable file, I/O errors.
    pub fn load(path: &Path) -> Result<Self, ErrorCode> {
        let apps = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::StorageCorrupted)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { apps })
    }

    /// The executable of `app`, when it is a real, absolute program file.
    fn executable(&self, app: SuiteApp) -> Option<&Path> {
        self.apps.get(&app).map(PathBuf::as_path).filter(|p| p.is_absolute() && p.is_file() && is_program(p))
    }
}

/// Windows: an `.exe` only (a `.bat` / `.cmd` would run through `cmd.exe`).
pub(crate) fn is_program(path: &Path) -> bool {
    !cfg!(windows) || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

impl SuiteAppLauncher for ProcessSuiteLauncher {
    fn is_installed(&self, app: SuiteApp) -> bool {
        self.executable(app).is_some()
    }

    fn open(&self, app: SuiteApp, path: &Path) -> Result<(), ErrorCode> {
        let exe = self.executable(app).ok_or(ErrorCode::CapabilityMissing { capability: RequiredCapability::SuiteApp { app } })?;
        Command::new(exe)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(drop)
            .map_err(|_| ErrorCode::PlatformFailure { service: PlatformService::SuiteApp })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_and_unknown_or_non_program_paths_are_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let none = ProcessSuiteLauncher::load(&dir.path().join(SUITE_APPS_FILE)).unwrap();
        assert!(SuiteApp::ALL.iter().all(|a| !none.is_installed(*a)));

        let script = dir.path().join("VietWord.bat");
        std::fs::write(&script, "@echo off").unwrap();
        let exe = dir.path().join("VietPdf.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let file = dir.path().join(SUITE_APPS_FILE);
        let json = serde_json::json!({ "viet_word": script, "viet_pdf": exe, "viet_cell": "relative.exe" });
        std::fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();
        let launcher = ProcessSuiteLauncher::load(&file).unwrap();
        assert_eq!(launcher.is_installed(SuiteApp::VietWord), !cfg!(windows), "scripts are refused on Windows");
        assert!(launcher.is_installed(SuiteApp::VietPdf));
        assert!(!launcher.is_installed(SuiteApp::VietCell), "relative path");
        assert!(!launcher.is_installed(SuiteApp::VietSlide));
        assert_eq!(
            launcher.open(SuiteApp::VietSlide, Path::new("x.pptx")),
            Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::SuiteApp { app: SuiteApp::VietSlide } })
        );

        std::fs::write(&file, b"not json").unwrap();
        assert_eq!(ProcessSuiteLauncher::load(&file), Err(ErrorCode::StorageCorrupted));
    }
}
