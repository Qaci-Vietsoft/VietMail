//! Where the VietSoft Suite applications are installed, and the launcher that starts them on an
//! attachment.
//!
//! Applications come from V-Launcher ([`LauncherApps`]). An optional `suite-apps.json` names
//! others, or replaces those: it maps an application to the absolute path of its executable, for
//! example `{ "viet_word": "C:\\Program Files\\VietSoft\\VietWord\\VietWord.exe" }`. An application
//! in neither, or whose executable is gone, is "not installed". On macOS the path may also be an
//! application bundle (`/Applications/VietWord.app`), which `/usr/bin/open` starts.
//! An executable is started directly with the file as its only argument: never through a
//! shell, a script interpreter or a file association.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use vietmail_core_types::{ErrorCode, PlatformService, RequiredCapability, SuiteApp};
use vietmail_ports::SuiteAppLauncher;

use crate::launcher_apps::{LauncherApps, start};

/// File (beside the store) naming the Suite executables.
pub const SUITE_APPS_FILE: &str = "suite-apps.json";

/// Starts Suite applications as plain processes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessSuiteLauncher {
    apps: BTreeMap<SuiteApp, PathBuf>,
    launcher: Option<LauncherApps>,
}

impl ProcessSuiteLauncher {
    /// The applications available to a VietMail with this data directory: its
    /// `suite-apps.json`, then what V-Launcher installed.
    ///
    /// # Errors
    /// Those of [`ProcessSuiteLauncher::load`].
    pub fn for_data_dir(data_dir: &Path) -> Result<Self, ErrorCode> {
        let launcher = LauncherApps::for_data_dir(data_dir);
        Ok(Self { launcher, ..Self::load(&data_dir.join(SUITE_APPS_FILE))? })
    }

    /// Reads `suite-apps.json` alone; a missing file means nothing is installed.
    ///
    /// # Errors
    /// `storage_corrupted` for an unreadable file, I/O errors.
    pub fn load(path: &Path) -> Result<Self, ErrorCode> {
        let apps = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::StorageCorrupted)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { apps, launcher: None })
    }

    /// The executable of `app`, when it is a real, absolute program file.
    fn executable(&self, app: SuiteApp) -> Option<PathBuf> {
        let named = self.apps.get(&app).filter(|p| p.is_absolute() && can_start(p)).cloned();
        named.or_else(|| self.launcher.as_ref()?.executable(launcher_id(app)))
    }
}

/// The application's name in V-Launcher's catalogue.
const fn launcher_id(app: SuiteApp) -> &'static str {
    match app {
        SuiteApp::VietWord => "vietword",
        SuiteApp::VietCell => "vietcell",
        SuiteApp::VietSlide => "vietslide",
        SuiteApp::VietPdf => "vietpdf",
    }
}

/// Windows: an `.exe` only (a `.bat` / `.cmd` would run through `cmd.exe`).
pub(crate) fn is_program(path: &Path) -> bool {
    !cfg!(windows) || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// macOS: an application bundle (a folder named `.app` with its `Info.plist`).
pub(crate) fn is_bundle(path: &Path) -> bool {
    cfg!(target_os = "macos")
        && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"))
        && path.join("Contents").join("Info.plist").is_file()
}

/// Whether [`start`] can start `path`: a program file or an application bundle.
pub(crate) fn can_start(path: &Path) -> bool {
    is_bundle(path) || (path.is_file() && is_program(path))
}

impl SuiteAppLauncher for ProcessSuiteLauncher {
    fn is_installed(&self, app: SuiteApp) -> bool {
        self.executable(app).is_some()
    }

    fn open(&self, app: SuiteApp, path: &Path) -> Result<(), ErrorCode> {
        let exe = self.executable(app).ok_or(ErrorCode::CapabilityMissing { capability: RequiredCapability::SuiteApp { app } })?;
        start(self.launcher.as_ref(), &exe, Some(path)).map_err(|_| ErrorCode::PlatformFailure { service: PlatformService::SuiteApp })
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

    #[cfg(target_os = "macos")]
    #[test]
    fn an_application_bundle_is_a_program_and_a_plain_folder_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("VietWord.app");
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        std::fs::write(bundle.join("Contents/Info.plist"), "<plist/>").unwrap();
        let empty = dir.path().join("VietPdf.app");
        std::fs::create_dir(&empty).unwrap();
        let file = dir.path().join(SUITE_APPS_FILE);
        let json = serde_json::json!({ "viet_word": bundle, "viet_pdf": empty, "viet_cell": dir.path() });
        std::fs::write(&file, json.to_string()).unwrap();
        let launcher = ProcessSuiteLauncher::load(&file).unwrap();
        assert!(launcher.is_installed(SuiteApp::VietWord));
        assert!(!launcher.is_installed(SuiteApp::VietPdf), "no Info.plist");
        assert!(!launcher.is_installed(SuiteApp::VietCell), "a folder");
    }

    #[test]
    fn applications_installed_by_the_launcher_need_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Launcher");
        let data_dir = root.join("appdata").join("vietmail");
        std::fs::create_dir_all(&data_dir).unwrap();
        crate::launcher_apps::tests::install(&root, &[("vietword", "0.1.0", "vietword.exe")]);
        let launcher = ProcessSuiteLauncher::for_data_dir(&data_dir).unwrap();
        assert!(launcher.is_installed(SuiteApp::VietWord));
        assert!(!launcher.is_installed(SuiteApp::VietCell));

        // Installed while VietMail runs: found without a restart.
        crate::launcher_apps::tests::install(&root, &[("vietcell", "0.3.0", "VietCell/vietcell.exe")]);
        assert!(launcher.is_installed(SuiteApp::VietCell));

        // `suite-apps.json` comes first.
        let own = dir.path().join("MyCell.exe");
        std::fs::write(&own, b"MZ").unwrap();
        let json = serde_json::json!({ "viet_cell": own });
        std::fs::write(data_dir.join(SUITE_APPS_FILE), json.to_string()).unwrap();
        let launcher = ProcessSuiteLauncher::for_data_dir(&data_dir).unwrap();
        assert_eq!(launcher.executable(SuiteApp::VietCell), Some(own));
    }
}
