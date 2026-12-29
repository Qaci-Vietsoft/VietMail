//! `vietmail-desktop`: opens the data directory and shows the window at once, while the engine
//! starts with background sync on another thread. A data directory without accounts opens on the
//! first-run screen (**Đăng nhập với Google**; the sample mailbox only when the user picks
//! **Xem thử**); an existing mailbox opens as it was;
//! when V-Launcher started it, the launch code is exchanged for a V-Eco session afterwards, in
//! the background, so the mailbox never waits on the network.
//!
//! `vietmail-desktop [--data-dir <dir>] [--renderer glow|wgpu]`; the default data directory is
//! the V-Launcher's `FECO_APP_DATA_DIR`, else `%LOCALAPPDATA%\VietMail` (macOS:
//! `~/Library/Application Support/VietMail`). It also holds the
//! window preferences (`ui-prefs.json`) and the S/MIME root certificates (`trust-anchors\`).
//! The renderer can also be set with `VIETMAIL_RENDERER`.
//!
//! Built with the `preview-profile` feature (internal tester builds only), the default is instead
//! `%LOCALAPPDATA%\VietMail-Preview-20261215-R3`, whatever `FECO_APP_DATA_DIR` says, so a
//! double-clicked EXE never touches the main profile; an explicit `--data-dir` still wins. With
//! no usable `%LOCALAPPDATA%` such a build refuses to start rather than guess a folder.
//!
//! A start that fails before the window shows (data folder, background runtime, renderer) is
//! reported in a Windows message box: release builds have no console for `eprintln!`.
//!
//! Renderer: `wgpu` (when built with the `wgpu` feature) if a GPU adapter is found and the session
//! is not Remote Desktop; otherwise `glow` (OpenGL), which also runs on VMs and over RDP.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use vietmail_host::{Host, HostOptions, default_data_dir};
use vietmail_ui_egui::{startup, veco};

/// The value after `--<name>` on the command line.
fn arg(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == name {
            return args.next();
        }
    }
    None
}

/// Built for internal testers: the default data directory is [`PREVIEW_DIR`], never the main one.
const PREVIEW_PROFILE: bool = cfg!(feature = "preview-profile");

/// The tester profile under `%LOCALAPPDATA%`, apart from `VietMail` and the 14/12 Alpha's
/// `VietMail-Preview-20261214`.
const PREVIEW_DIR: &str = "VietMail-Preview-20261215-R3";

/// How the start-up messages name this system, its folders and its command line.
#[cfg(windows)]
mod system {
    pub const NAME: &str = "Windows";
    pub const APP_DATA: &str = "%LOCALAPPDATA%";
    pub const PREVIEW_PARENT: &str = "%LOCALAPPDATA%\\";
    pub const OPEN_SHELL: &str = "Mở PowerShell trong thư mục chứa vietmail-desktop.exe và";
    pub const PROGRAM: &str = ".\\vietmail-desktop.exe";
    pub const TRIAL_DIR: &str = "D:\\VietMail-Thu";
    pub const NO_OPENGL: &str = "Trên máy ảo hoặc Remote Desktop, VietMail cần OpenGL 2 trở lên: cập nhật trình điều \
         khiển đồ họa hoặc mở trên máy thật.";
}
#[cfg(target_os = "macos")]
mod system {
    pub const NAME: &str = "macOS";
    pub const APP_DATA: &str = "~/Library/Application Support";
    pub const PREVIEW_PARENT: &str = "~/Library/Application Support/";
    pub const OPEN_SHELL: &str = "Mở Terminal và";
    pub const PROGRAM: &str = "/Applications/VietMail.app/Contents/MacOS/vietmail-desktop";
    pub const TRIAL_DIR: &str = "$HOME/VietMail-Thu";
    pub const NO_OPENGL: &str = "Trên máy ảo, VietMail cần OpenGL 2 trở lên: hãy mở trên máy thật.";
}
#[cfg(target_os = "linux")]
mod system {
    pub const NAME: &str = "Linux";
    pub const APP_DATA: &str = "~/.local/share";
    pub const PREVIEW_PARENT: &str = "~/.local/share/";
    pub const OPEN_SHELL: &str = "Mở Terminal trong thư mục chứa vietmail-desktop và";
    pub const PROGRAM: &str = "./vietmail-desktop";
    pub const TRIAL_DIR: &str = "$HOME/VietMail-Thu";
    pub const NO_OPENGL: &str = "VietMail cần OpenGL 2 trở lên: cập nhật trình điều khiển đồ họa (Mesa) hoặc mở trên \
         máy thật.";
}

/// Why VietMail could not start; each says what the user can do about it.
#[derive(Debug)]
enum StartupError {
    /// A tester build found no `%LOCALAPPDATA%` to put its own profile in.
    NoSafeProfile,
    /// A tester build was given `--data-dir` without a folder after it.
    EmptyDataDir,
    Busy,
    CreateDataDir(PathBuf, std::io::Error),
    Runtime(std::io::Error),
    Window(eframe::Renderer, String),
}

impl StartupError {
    /// The message box text (Vietnamese, no secrets: a folder path and the system's error).
    fn message(&self) -> String {
        let profile = if PREVIEW_PROFILE {
            format!("Bỏ --data-dir để dùng thư mục thử mặc định {}{PREVIEW_DIR}.", system::PREVIEW_PARENT)
        } else {
            "Bỏ --data-dir để dùng thư mục mặc định.".to_owned()
        };
        match self {
            Self::Busy => "VietMail đang mở thư mục này nhưng chưa phản hồi. Hãy đợi một lát rồi thử lại. Nếu vẫn không được, hãy đóng cửa sổ VietMail cũ rồi mở lại.".to_owned(),
            Self::NoSafeProfile => format!(
                "Bản thử nghiệm không tìm thấy thư mục {} nên không mở, để không ghi vào hồ \
                 sơ VietMail chính.\n\n{} chạy:\n\
                 {} --data-dir \"<thư mục thử riêng>\"\n\nNếu vẫn lỗi, báo người phụ \
                 trách. Chưa có dữ liệu nào được ghi.",
                system::APP_DATA,
                system::OPEN_SHELL,
                system::PROGRAM
            ),
            Self::EmptyDataDir => format!(
                "Thiếu thư mục sau --data-dir nên VietMail không mở.\n\nGhi đường dẫn đầy đủ trong dấu \
                 ngoặc kép, ví dụ:\n{} --data-dir \"{}\"\n{profile}",
                system::PROGRAM,
                system::TRIAL_DIR
            ),
            Self::CreateDataDir(dir, e) => format!(
                "Không tạo được thư mục dữ liệu:\n{}\n\nLỗi hệ thống: {e}\n\nKiểm tra ổ đĩa còn chỗ trống và \
                 bạn có quyền ghi vào thư mục này, hoặc mở bằng --data-dir \"<thư mục khác>\". {profile}",
                dir.display()
            ),
            Self::Runtime(e) => format!(
                "Không khởi tạo được phần chạy nền của VietMail.\n\nLỗi hệ thống: {e}\n\nĐóng bớt ứng dụng \
                 hoặc khởi động lại {} rồi mở lại. Nếu vẫn lỗi, báo người phụ trách kèm nội dung này.",
                system::NAME
            ),
            Self::Window(renderer, e) => {
                let glow = matches!(renderer, eframe::Renderer::Glow);
                let used = if glow { "glow (OpenGL)" } else { "wgpu" };
                // The other renderer, when this build has one (a build without `wgpu` has only glow).
                let other = if !glow {
                    Some("glow")
                } else if cfg!(feature = "wgpu") {
                    Some("wgpu")
                } else {
                    None
                };
                let retry = other.map_or_else(String::new, |other| {
                    format!(
                        "{} thử:\n{} --renderer {other}\n\n",
                        system::OPEN_SHELL,
                        system::PROGRAM
                    )
                });
                format!(
                    "Không mở được cửa sổ VietMail với bộ vẽ {used}.\n\nLỗi: {e}\n\n{retry}{} \
                     Báo người phụ trách kèm nội dung này nếu vẫn lỗi.",
                    system::NO_OPENGL
                )
            }
        }
    }

    /// Shows the error where the user sees it: a message box (release builds have no console),
    /// and stderr for a console launch.
    fn report(&self) -> ExitCode {
        let text = self.message();
        eprintln!("vietmail-desktop: {text}");
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("VietMail không khởi động được")
            .set_description(text)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
        ExitCode::FAILURE
    }
}

/// `Some(value)` when `--<name>` is on the command line (`Some(None)`: nothing after it).
fn flag(args: &[String], name: &str) -> Option<Option<String>> {
    let at = args.iter().position(|a| a == name)?;
    Some(args.get(at + 1).cloned())
}

/// The data directory. Ordinary builds: `--data-dir`, else the host's default (Launcher's
/// `FECO_APP_DATA_DIR`, else `%LOCALAPPDATA%\VietMail`), as before. Tester builds (`preview`):
/// a non-empty `--data-dir`, else [`PREVIEW_DIR`] under an absolute `%LOCALAPPDATA%` (macOS:
/// `~/Library/Application Support`), else an
/// error, never the main profile.
fn pick_data_dir(
    dir_arg: Option<Option<String>>,
    preview: bool,
    local_app_data: Option<OsString>,
    ordinary_default: impl FnOnce() -> PathBuf,
) -> Result<PathBuf, StartupError> {
    if !preview {
        return Ok(dir_arg.flatten().map_or_else(ordinary_default, PathBuf::from));
    }
    match dir_arg {
        Some(Some(dir)) if !dir.trim().is_empty() => Ok(PathBuf::from(dir)),
        Some(_) => Err(StartupError::EmptyDataDir),
        None => local_app_data
            .map(PathBuf::from)
            .filter(|base| base.is_absolute())
            .map(|base| base.join(PREVIEW_DIR))
            .ok_or(StartupError::NoSafeProfile),
    }
}

fn data_dir() -> Result<PathBuf, StartupError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    pick_data_dir(flag(&args, "--data-dir"), PREVIEW_PROFILE, vietmail_host::user_data_dir(), default_data_dir)
}

/// A Remote Desktop session (`SESSIONNAME` is `RDP-Tcp#n` there, `Console` locally).
fn remote_desktop() -> bool {
    std::env::var("SESSIONNAME").is_ok_and(|s| s.to_ascii_uppercase().starts_with("RDP-"))
}

#[cfg(feature = "wgpu")]
fn gpu_adapter(runtime: &tokio::runtime::Runtime) -> bool {
    use eframe::wgpu;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    runtime.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).is_ok()
}

fn renderer(runtime: &tokio::runtime::Runtime) -> eframe::Renderer {
    let asked = arg("--renderer").or_else(|| std::env::var("VIETMAIL_RENDERER").ok()).map(|r| r.to_ascii_lowercase());
    if asked.as_deref() == Some("glow") || remote_desktop() {
        return eframe::Renderer::Glow;
    }
    #[cfg(feature = "wgpu")]
    if gpu_adapter(runtime) {
        return eframe::Renderer::Wgpu;
    }
    let _ = runtime;
    if asked.as_deref() == Some("wgpu") {
        eprintln!("vietmail-desktop: wgpu unavailable (no GPU adapter or not built with it); using glow");
    }
    eframe::Renderer::Glow
}

#[cfg(windows)]
fn options(dir: PathBuf) -> HostOptions {
    HostOptions::windows(dir, true)
}

#[cfg(target_os = "macos")]
fn options(dir: PathBuf) -> HostOptions {
    HostOptions::macos(dir, true)
}

#[cfg(target_os = "linux")]
fn options(dir: PathBuf) -> HostOptions {
    HostOptions::linux(dir, true)
}

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => e.report(),
    }
}

fn start() -> Result<(), StartupError> {
    let dir = data_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| StartupError::CreateDataDir(dir.clone(), e))?;
    let _profile_guard = {
        use vietmail_platform_win::instance::{Launch, enter};
        match enter(&dir).map_err(|e| StartupError::CreateDataDir(dir.clone(), e))? {
            Launch::Primary(file) => file,
            Launch::Activated => return Ok(()),
            Launch::Unavailable => return Err(StartupError::Busy),
        }
    };
    if let Err(e) = vietmail_platform_win::notifier::register() {
        eprintln!("VietMail không đăng ký được thông báo: {e}");
    }
    // Nothing is seeded here: the first-run screen offers Google sign-in, and the sample mailbox
    // only when asked for ("Xem thử").
    let notes = Vec::new();
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("vietmail-engine")
            .build()
            .map_err(StartupError::Runtime)?,
    );
    // The window opens at once; the host (store, engine, accounts) opens on another thread
    // behind "Đang mở hộp thư…". The V-Launcher sign-in follows once the mailbox shows.
    let veco = veco::VecoState::at_launch(|key| std::env::var_os(key));
    let open_rt = Arc::clone(&runtime);
    let open_dir = dir.clone();
    let open = move || open_rt.block_on(Host::open_preview(options(open_dir)));
    let renderer = renderer(&runtime);
    let viewport = eframe::egui::ViewportBuilder::default();
    // An empty icon keeps the one in VietMail.app; eframe would put its own in the Dock.
    #[cfg(target_os = "macos")]
    let viewport = viewport.with_icon(eframe::egui::IconData::default());
    // The name Linux desktops group the window under.
    #[cfg(target_os = "linux")]
    let viewport = match eframe::icon_data::from_png_bytes(include_bytes!("../assets/vietmail.png")) {
        Ok(icon) => viewport.with_app_id("vietmail").with_icon(icon),
        Err(_) => viewport.with_app_id("vietmail"),
    };
    let native = eframe::NativeOptions {
        renderer,
        viewport: viewport
            .with_title(if PREVIEW_PROFILE { "VietMail Preview R3 (thử nghiệm)" } else { "VietMail" })
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 640.0]),
        ..Default::default()
    };
    let rt = Arc::clone(&runtime);
    eframe::run_native(
        "VietMail",
        native,
        Box::new(move |cc| Ok(Box::new(startup::Startup::new(cc, rt, dir, notes, veco, open)))),
    )
    .map_err(|e| StartupError::Window(renderer, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|&a| a.to_owned()).collect()
    }

    fn local() -> Option<OsString> {
        Some(std::env::temp_dir().join("LocalAppData").into_os_string())
    }

    /// Stands for the host's default (Launcher folder or `%LOCALAPPDATA%\VietMail`).
    fn main_profile() -> PathBuf {
        PathBuf::from("main-profile")
    }

    #[test]
    fn ordinary_builds_pick_the_folder_as_before() {
        let pick = |a: &[&str]| pick_data_dir(flag(&args(a), "--data-dir"), false, local(), main_profile).unwrap();
        assert_eq!(pick(&[]), main_profile());
        assert_eq!(pick(&["--renderer", "glow"]), main_profile());
        assert_eq!(pick(&["--data-dir", "D:\\Thu"]), PathBuf::from("D:\\Thu"));
        assert_eq!(pick(&["--data-dir"]), main_profile(), "a missing value falls back, as before");
    }

    #[test]
    fn a_tester_build_opens_its_own_profile_and_never_the_main_one() {
        let pick = |a: &[&str], local| pick_data_dir(flag(&args(a), "--data-dir"), true, local, main_profile);
        let isolated = PathBuf::from(local().unwrap()).join("VietMail-Preview-20261215-R3");
        // Double-click: no arguments; the Launcher's folder is not looked at.
        assert_eq!(pick(&[], local()).unwrap(), isolated);
        assert_eq!(pick(&["--renderer", "glow"], local()).unwrap(), isolated);
        assert_eq!(pick(&["--data-dir", "D:\\Thu R2"], local()).unwrap(), PathBuf::from("D:\\Thu R2"));
        assert!(matches!(pick(&["--data-dir"], local()), Err(StartupError::EmptyDataDir)));
        assert!(matches!(pick(&["--data-dir", " "], local()), Err(StartupError::EmptyDataDir)));
        for unsafe_base in [None, Some(OsString::new()), Some(OsString::from("relative"))] {
            assert!(matches!(pick(&[], unsafe_base), Err(StartupError::NoSafeProfile)));
        }
    }

    #[test]
    fn startup_errors_say_what_to_do() {
        let io = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
        let no_profile = StartupError::NoSafeProfile.message();
        assert!(no_profile.contains(system::APP_DATA) && no_profile.contains("--data-dir"));
        assert!(StartupError::EmptyDataDir.message().contains("dấu ngoặc kép"));
        let folder = StartupError::CreateDataDir(PathBuf::from("D:\\Thu"), io()).message();
        assert!(folder.contains("D:\\Thu") && folder.contains("access denied") && folder.contains("quyền ghi"));
        assert!(StartupError::Runtime(io()).message().contains(&format!("khởi động lại {}", system::NAME)));
        let window = StartupError::Window(eframe::Renderer::Glow, "no OpenGL".into()).message();
        assert!(window.contains("glow (OpenGL)") && window.contains("no OpenGL"));
        assert_eq!(window.contains("--renderer wgpu"), cfg!(feature = "wgpu"), "only a renderer this build has");
        #[cfg(feature = "wgpu")]
        assert!(
            StartupError::Window(eframe::Renderer::Wgpu, "no adapter".into()).message().contains("--renderer glow")
        );
    }
}
