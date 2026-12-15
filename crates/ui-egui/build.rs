//! Embeds Windows PE version information (`VS_VERSION_INFO`) into `vietmail-desktop.exe`
//! using the Windows SDK resource compiler (`rc.exe`), with no external crate dependencies.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_PREVIEW_PROFILE");
    println!("cargo:rerun-if-env-changed=VIETMAIL_REQUIRE_VERSION_INFO");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return ExitCode::SUCCESS;
    }

    let required = env::var("VIETMAIL_REQUIRE_VERSION_INFO").as_deref() == Ok("1");
    match embed_version_resource() {
        Ok(res_path) => {
            println!("cargo:rustc-link-arg-bin=vietmail-desktop={}", res_path.display());
            ExitCode::SUCCESS
        }
        Err(err) if required => {
            eprintln!("vietmail-ui-egui build.rs: {err}");
            ExitCode::FAILURE
        }
        Err(err) => {
            println!("cargo:warning=vietmail-desktop PE version resource skipped: {err}");
            ExitCode::SUCCESS
        }
    }
}

fn embed_version_resource() -> Result<PathBuf, String> {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR is not set")?);
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
    let (major, minor, patch) = parse_version_tuple(&version);
    let preview = env::var_os("CARGO_FEATURE_PREVIEW_PROFILE").is_some();
    let description = if preview { "VietMail Preview" } else { "VietMail" };

    let rc_content = render_rc(&version, major, minor, patch, description);
    let rc_path = out_dir.join("vietmail-version.rc");
    let res_path = out_dir.join("vietmail-version.res");
    fs::write(&rc_path, rc_content).map_err(|e| format!("failed to write {}: {e}", rc_path.display()))?;

    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "x86_64".to_owned());
    let sdk_arch = match target_arch.as_str() {
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => "x64",
    };
    let rc_exe = find_rc_exe(sdk_arch).ok_or_else(|| {
        format!("Windows SDK rc.exe ({sdk_arch}) not found on PATH or under Windows Kits\\10\\bin")
    })?;

    let output = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .output()
        .map_err(|e| format!("failed to run {}: {e}", rc_exe.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "{} failed ({}): {}{}",
            rc_exe.display(),
            output.status,
            stdout.trim(),
            stderr.trim()
        ));
    }
    if !res_path.is_file() {
        return Err(format!("rc.exe did not produce {}", res_path.display()));
    }
    Ok(res_path)
}

fn parse_version_tuple(version: &str) -> (u16, u16, u16) {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.');
    let major = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    (major, minor, patch)
}

fn escape_rc(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\"\"")
}

fn render_rc(version: &str, major: u16, minor: u16, patch: u16, description: &str) -> String {
    let ver = escape_rc(version);
    let desc = escape_rc(description);
    format!(
        "\
#pragma code_page(65001)

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK \"StringFileInfo\"
    BEGIN
        BLOCK \"040904b0\"
        BEGIN
            VALUE \"CompanyName\", \"VietSoft\\0\"
            VALUE \"FileDescription\", \"{desc}\\0\"
            VALUE \"FileVersion\", \"{ver}\\0\"
            VALUE \"InternalName\", \"vietmail-desktop\\0\"
            VALUE \"LegalCopyright\", \"Copyright (c) VietSoft\\0\"
            VALUE \"OriginalFilename\", \"vietmail-desktop.exe\\0\"
            VALUE \"ProductName\", \"VietMail\\0\"
            VALUE \"ProductVersion\", \"{ver}\\0\"
        END
    END
    BLOCK \"VarFileInfo\"
    BEGIN
        VALUE \"Translation\", 0x0409, 1200
    END
END
"
    )
}

fn find_rc_exe(sdk_arch: &str) -> Option<PathBuf> {
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Some(bin_path) = env::var_os("WindowsSdkVerBinPath") {
        let candidate = PathBuf::from(bin_path).join(sdk_arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Some(sdk_dir) = env::var_os("WindowsSdkDir")
        && let Some(found) = newest_kit_rc(&PathBuf::from(sdk_dir).join("bin"), sdk_arch)
    {
        return Some(found);
    }

    for root_var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(root) = env::var_os(root_var)
            && let Some(found) = newest_kit_rc(&PathBuf::from(root).join("Windows Kits").join("10").join("bin"), sdk_arch)
        {
            return Some(found);
        }
    }

    for fallback in [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ] {
        if let Some(found) = newest_kit_rc(Path::new(fallback), sdk_arch) {
            return Some(found);
        }
    }

    None
}

fn newest_kit_rc(bin_root: &Path, sdk_arch: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(bin_root).ok()?;
    let mut versions: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    versions.sort();
    for dir in versions.into_iter().rev() {
        let candidate = dir.join(sdk_arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
