//! The applications V-Launcher installed on this machine, read from its `state.json`:
//! `<root>/apps/<id>/<version>/<entry>`, where `<root>` also holds the data directory it gives
//! VietMail (`<root>/appdata/vietmail`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::suite_apps::{can_start, is_bundle};

const STATE_FILE: &str = "state.json";

/// Finds what V-Launcher installed. The state file is read at each look-up, so an application
/// installed or updated while VietMail runs is found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherApps {
    root: PathBuf,
}

impl LauncherApps {
    /// The launcher `data_dir` belongs to: the one that started VietMail, or, for the standalone
    /// `%LOCALAPPDATA%\VietMail`, the one installed for the same Windows user.
    #[must_use]
    pub fn for_data_dir(data_dir: &Path) -> Option<Self> {
        let parent = data_dir.parent()?;
        let root = if parent.file_name()? == "appdata" {
            parent.parent()?.to_owned()
        } else {
            parent.join("F-Eco").join("Launcher")
        };
        root.join(STATE_FILE).is_file().then_some(Self { root })
    }

    /// The program of the installed version of application `id` (`vietword`).
    pub(crate) fn executable(&self, id: &str) -> Option<PathBuf> {
        let state: serde_json::Value = serde_json::from_slice(&std::fs::read(self.root.join(STATE_FILE)).ok()?).ok()?;
        let current = state.get("apps")?.get(id)?.get("current")?;
        let mut path = self.root.join("apps").join(id);
        for value in ["version", "entry"] {
            for part in current.get(value)?.as_str()?.split(['/', '\\']) {
                if matches!(part, "" | "." | "..") || part.contains(':') {
                    return None;
                }
                path.push(part);
            }
        }
        (path.is_absolute() && can_start(&path)).then_some(path)
    }

    /// The data directory V-Launcher gives `program`, when it is one of the applications it
    /// installed.
    fn data_dir_of(&self, program: &Path) -> Option<PathBuf> {
        let id = program.strip_prefix(self.root.join("apps")).ok()?.components().next()?;
        Some(self.root.join("appdata").join(id))
    }

    /// The installed VietCalendar. The launcher only holds its installer, which must not be run
    /// from here; the program itself is under `programs` (`%LOCALAPPDATA%\Programs`).
    pub(crate) fn vietcalendar(launcher: Option<&Self>, programs: Option<&Path>) -> Option<PathBuf> {
        let setup = |p: &Path| p.file_name().is_none_or(|n| n.to_string_lossy().to_ascii_lowercase().contains("setup"));
        launcher.and_then(|l| l.executable("vietcalendar")).filter(|p| !setup(p)).or_else(|| {
            programs.map(|dir| dir.join("VietCalendar").join("vietcalendar-desktop.exe")).filter(|p| p.is_file())
        })
    }
}

/// Starts another application, on `file` if given. One that `launcher` installed opens on the data
/// it has when V-Launcher starts it; without that it would show an empty profile of its own.
pub(crate) fn start(launcher: Option<&LauncherApps>, program: &Path, file: Option<&Path>) -> std::io::Result<()> {
    let mut command = command(launcher, program, file);
    if !is_bundle(program) {
        return command.spawn().map(drop);
    }
    // `open` returns as soon as the application is starting, and says when it cannot be started.
    let status = command.status()?;
    if status.success() { Ok(()) } else { Err(std::io::Error::other("the application did not start")) }
}

/// The launcher variables meant for VietMail (its sign-in code, its data directory) are left out.
fn command(launcher: Option<&LauncherApps>, program: &Path, file: Option<&Path>) -> Command {
    let mut command = if is_bundle(program) {
        let mut open = Command::new("/usr/bin/open");
        open.arg("-a").arg(program);
        open
    } else {
        Command::new(program)
    };
    command.args(file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("FECO_") {
            command.env_remove(name);
        }
    }
    if let Some(dir) = launcher.and_then(|l| l.data_dir_of(program)) {
        command.env("FECO_APP_DATA_DIR", dir);
    }
    command
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A launcher in `root` whose `state.json` lists `(id, version, entry)`; creates the files
    /// of those whose path stays inside the launcher.
    pub(crate) fn install(root: &Path, apps: &[(&str, &str, &str)]) {
        let mut state = serde_json::Map::new();
        for (id, version, entry) in apps {
            state.insert((*id).to_owned(), serde_json::json!({ "current": { "version": version, "entry": entry } }));
            let file = root.join("apps").join(id).join(version).join(entry);
            if !entry.contains("..") && !version.contains("..") {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, b"MZ").unwrap();
            }
        }
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join(STATE_FILE), serde_json::json!({ "apps": state }).to_string()).unwrap();
    }

    #[test]
    fn the_launcher_is_found_from_both_data_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("F-Eco").join("Launcher");
        let launched = root.join("appdata").join("vietmail");
        let standalone = dir.path().join("VietMail");
        assert_eq!(LauncherApps::for_data_dir(&launched), None, "no launcher");
        install(&root, &[]);
        let found = Some(LauncherApps { root });
        assert_eq!(LauncherApps::for_data_dir(&launched), found);
        assert_eq!(LauncherApps::for_data_dir(&standalone), found);
    }

    #[test]
    fn only_a_program_inside_the_application_folder_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        std::fs::write(root.join("outside.exe"), b"MZ").unwrap();
        install(
            &root,
            &[
                ("vietcell", "0.3.0", "VietCell/vietcell.exe"),
                ("vietpdf", "1.0", "../../../outside.exe"),
                ("vietslide", "../../..", "outside.exe"),
                ("vietword", "0.1.0", "vietword.exe"),
            ],
        );
        let apps = LauncherApps { root: root.clone() };
        let cell = root.join("apps").join("vietcell").join("0.3.0").join("VietCell").join("vietcell.exe");
        assert_eq!(apps.executable("vietcell"), Some(cell));
        assert_eq!(apps.executable("vietpdf"), None);
        assert_eq!(apps.executable("vietslide"), None);
        assert_eq!(apps.executable("vietmail"), None, "not listed");
        std::fs::remove_file(apps.executable("vietword").unwrap()).unwrap();
        assert_eq!(apps.executable("vietword"), None, "removed from the disk");
    }

    #[test]
    fn an_application_of_the_launcher_opens_on_the_data_it_has_there() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        install(&root, &[("vietcell", "0.3.0", "VietCell/vietcell.exe")]);
        let apps = LauncherApps { root: root.clone() };
        let data_dir = |launcher: Option<&LauncherApps>, program: &Path| {
            let command = command(launcher, program, None);
            command.get_envs().find(|(name, _)| *name == "FECO_APP_DATA_DIR").and_then(|(_, dir)| dir.map(PathBuf::from))
        };
        let cell = apps.executable("vietcell").unwrap();
        assert_eq!(data_dir(Some(&apps), &cell), Some(root.join("appdata").join("vietcell")));
        assert_eq!(data_dir(Some(&apps), &root.join("VietCell.exe")), None, "installed by something else");
        assert_eq!(data_dir(None, &cell), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_bundle_is_started_by_the_system_with_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("VietCell.app");
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        std::fs::write(bundle.join("Contents/Info.plist"), "<plist/>").unwrap();
        let file = dir.path().join("a.xlsx");
        let command = command(None, &bundle, Some(&file));
        assert_eq!(command.get_program(), "/usr/bin/open");
        let expected: [&std::ffi::OsStr; 3] = ["-a".as_ref(), bundle.as_ref(), file.as_ref()];
        assert_eq!(command.get_args().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn the_vietcalendar_installer_is_never_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("launcher");
        install(&root, &[("vietcalendar", "0.1.2", "VietCalendar-0.1.2-Setup-x64.exe")]);
        let apps = LauncherApps { root: root.clone() };
        let programs = dir.path().join("Programs");
        assert_eq!(LauncherApps::vietcalendar(Some(&apps), Some(&programs)), None);
        let exe = programs.join("VietCalendar").join("vietcalendar-desktop.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"MZ").unwrap();
        assert_eq!(LauncherApps::vietcalendar(Some(&apps), Some(&programs)), Some(exe.clone()));
        assert_eq!(LauncherApps::vietcalendar(None, Some(&programs)), Some(exe));
        install(&root, &[("vietcalendar", "0.2.0", "vietcalendar-desktop.exe")]);
        assert_eq!(LauncherApps::vietcalendar(Some(&apps), None), apps.executable("vietcalendar"));
        assert!(apps.executable("vietcalendar").is_some());
    }
}
