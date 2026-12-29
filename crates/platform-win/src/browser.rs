//! Opening the system browser (OAuth sign-in, a link the user chose to follow).
#![allow(unsafe_code)]

use vietmail_core_types::{ErrorCode, InputField, PlatformService};
use vietmail_ports::BrowserLauncher;

/// Only web URLs reach the shell: any other scheme could start a local program
/// (`file:`, `ms-settings:`, custom protocol handlers), and embedded credentials are refused.
///
/// # Errors
/// `invalid_input { url }`.
pub fn validate_url(raw: &str) -> Result<String, ErrorCode> {
    let bad = ErrorCode::InvalidInput { field: InputField::Url };
    let url = url::Url::parse(raw.trim()).map_err(|_| bad.clone())?;
    let web = matches!(url.scheme(), "http" | "https");
    if !web || url.host_str().is_none_or(str::is_empty) || !url.username().is_empty() || url.password().is_some() {
        return Err(bad);
    }
    Ok(url.into())
}

/// `ShellExecuteW("open", url)`; `/usr/bin/open` on macOS, `xdg-open` on Linux.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemBrowser;

impl BrowserLauncher for SystemBrowser {
    fn open_url(&self, url: &str) -> Result<(), ErrorCode> {
        shell_open(&validate_url(url)?)
    }
}

/// Opens a VietCalendar URI produced from an installer-selected scheme and an event ID.
///
/// # Errors
/// Invalid VietCalendar URI, missing registration or failure to launch its handler.
pub fn open_vietcalendar(uri: &str) -> Result<(), ErrorCode> {
    validate_vietcalendar(uri)?;
    shell_open(uri)
}

fn validate_vietcalendar(uri: &str) -> Result<(), ErrorCode> {
    let bad = ErrorCode::InvalidInput { field: InputField::Url };
    let (scheme, target) = uri.split_once("://").ok_or_else(|| bad.clone())?;
    let calendar_scheme = scheme == "vietcalendar"
        || scheme.strip_prefix("vietcalendar-").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    let event = target.strip_prefix("event/").is_some_and(|id| {
        !id.is_empty() && id != "." && id != ".."
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
    });
    if calendar_scheme && (target.is_empty() || event) { Ok(()) } else { Err(bad) }
}

#[cfg(target_os = "macos")]
fn shell_open(url: &str) -> Result<(), ErrorCode> {
    // `url` was validated: it starts with its scheme, so `open` cannot read it as an option.
    let opened = std::process::Command::new("/usr/bin/open").arg(url).stdin(std::process::Stdio::null()).status();
    if opened.is_ok_and(|status| status.success()) {
        Ok(())
    } else {
        Err(ErrorCode::PlatformFailure { service: PlatformService::Browser })
    }
}

#[cfg(target_os = "linux")]
fn shell_open(url: &str) -> Result<(), ErrorCode> {
    // `url` was validated: it starts with its scheme.
    if crate::desktop::open(url.as_ref()) { Ok(()) } else { Err(ErrorCode::PlatformFailure { service: PlatformService::Browser }) }
}

#[cfg(windows)]
fn shell_open(url: &str) -> Result<(), ErrorCode> {
    use std::ptr;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `verb` and `wide` are NUL-terminated UTF-16 buffers alive for the call; the
    // optional arguments (window, parameters, directory) are null as the API allows.
    let result = unsafe { ShellExecuteW(ptr::null_mut(), verb.as_ptr(), wide.as_ptr(), ptr::null(), ptr::null(), SW_SHOWNORMAL) };
    // Values above 32 mean success (documented HINSTANCE convention).
    if result as usize > 32 { Ok(()) } else { Err(ErrorCode::PlatformFailure { service: PlatformService::Browser }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_urls_without_credentials_are_opened() {
        assert_eq!(
            validate_url("https://accounts.google.com/o/oauth2/v2/auth?client_id=x").unwrap(),
            "https://accounts.google.com/o/oauth2/v2/auth?client_id=x"
        );
        assert!(validate_url("http://127.0.0.1:5555/").is_ok());
        for bad in ["file:///C:/Windows/System32/calc.exe", "ms-settings:privacy", "javascript:alert(1)", "https://user:pw@evil.example/", "not a url", "https://"] {
            assert_eq!(validate_url(bad), Err(ErrorCode::InvalidInput { field: InputField::Url }), "{bad}");
        }
    }

    #[test]
    fn vietcalendar_has_a_separate_narrow_shell_entry_point() {
        for good in ["vietcalendar://", "vietcalendar://event/event_123", "vietcalendar-preview://event/123"] {
            assert!(validate_vietcalendar(good).is_ok());
            assert!(validate_url(good).is_err());
        }
        for bad in [
            "ms-settings://event/1", "vietcalendar://event/../1", "vietcalendar://event/%221",
            "vietcalendar://event/1?launch=cmd", "vietcalendar://event/a b",
        ] {
            assert!(validate_vietcalendar(bad).is_err(), "{bad}");
        }
    }
}
