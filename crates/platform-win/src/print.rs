//! Hand a static print page to the system's HTML viewer (the browser), which opens its print dialog (preview,
//! printer, save as PDF) by itself.
#![allow(unsafe_code)]

use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use tempfile::{Builder, TempDir, TempPath};
use vietmail_core_types::{ErrorCode, PlatformService, PrintDocument};
use vietmail_ports::PrintService;

/// Opens the print dialog once the page and its pictures are there.
const PRINT_SCRIPT: &str = r#"addEventListener("load",()=>print())"#;
/// The only script the page's Content-Security-Policy lets run: SHA-256 of [`PRINT_SCRIPT`].
const PRINT_SCRIPT_HASH: &str = "sha256-mLwZK/58pwnQlrLLG9VetvWBvS+jgUzfbG6LTwhkmas=";

/// The page with [`PRINT_SCRIPT`]. Both places are in the page's own head, before anything that
/// comes from the message.
fn with_print_dialog(html: &str) -> String {
    let policy = format!("default-src 'none'; script-src '{PRINT_SCRIPT_HASH}';");
    let script = format!("<script>{PRINT_SCRIPT}</script><title>");
    html.replacen("default-src 'none';", &policy, 1).replacen("<title>", &script, 1)
}

fn printing_failed() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::Printing }
}

/// Keeps previews in a dedicated, randomly named folder until the host closes. The viewer
/// may asynchronously open a file after the system accepts the request.
#[derive(Debug, Default)]
pub struct PagePrintService {
    directory: Mutex<Option<TempDir>>,
}

impl PagePrintService {
    fn write_page(&self, html: &str) -> Result<TempPath, ErrorCode> {
        let mut directory = self.directory.lock().map_err(|_| printing_failed())?;
        if directory.is_none() {
            *directory = Some(Builder::new().prefix("vietmail-print-").tempdir().map_err(|_| printing_failed())?);
        }
        let directory = directory.as_ref().ok_or_else(printing_failed)?;
        let mut file = Builder::new()
            .prefix("message-")
            .suffix(".html")
            .tempfile_in(directory.path())
            .map_err(|_| printing_failed())?;
        file.write_all(html.as_bytes()).map_err(|_| printing_failed())?;
        Ok(file.into_temp_path())
    }
}

#[cfg(target_os = "macos")]
fn preview(path: &Path) -> Result<(), ErrorCode> {
    // The path is absolute (a temporary file we just created), so `open` cannot read it as an option.
    let opened = std::process::Command::new("/usr/bin/open").arg(path).stdin(std::process::Stdio::null()).status();
    if opened.is_ok_and(|status| status.success()) { Ok(()) } else { Err(printing_failed()) }
}

#[cfg(target_os = "linux")]
fn preview(path: &Path) -> Result<(), ErrorCode> {
    // The path is absolute (a temporary file we just created).
    if crate::desktop::open(path.as_os_str()) { Ok(()) } else { Err(printing_failed()) }
}

#[cfg(windows)]
fn preview(path: &Path) -> Result<(), ErrorCode> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the reserved pointer is null. Initialize the calling thread for shell handlers
    // that use apartment-threaded COM, and balance a successful initialization below.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
        .ok()
        .map_err(|_| printing_failed())?;
    // SAFETY: both buffers are NUL-terminated and live for the call. The path comes from the
    // temporary file we just created. There is no command line, user-supplied verb or parameter.
    let result = unsafe {
        ShellExecuteW(ptr::null_mut(), verb.as_ptr(), file.as_ptr(), ptr::null(), ptr::null(), SW_SHOWNORMAL)
    };
    // SAFETY: balances the successful CoInitializeEx on this thread.
    unsafe { CoUninitialize() };
    if result as usize <= 32 {
        return Err(printing_failed());
    }
    Ok(())
}

impl PrintService for PagePrintService {
    fn print(&self, _document: &PrintDocument, html: &str) -> Result<(), ErrorCode> {
        // The port supplies the engine's static, CSP-protected render, never the original mail.
        let file = self.write_page(&with_print_dialog(html))?;
        preview(&file)?;
        file.keep().map_err(|_| printing_failed())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use sha2::Digest as _;
    use vietmail_core_types::UtcTimestamp;
    use vietmail_html_blocks::{PrintLabels, print_html};

    use super::*;

    #[test]
    fn previews_keep_the_static_render_and_use_generated_paths() {
        let print = PagePrintService::default();
        let doc = PrintDocument {
            subject: "..\\..\\Báo giá <script>alert(1)</script> & calc.exe".into(),
            from: vec![],
            to: vec![],
            cc: vec![],
            date: UtcTimestamp::from_millis(0),
            attachments: vec![],
            blocks: vec![],
        };
        let html = with_print_dialog(&print_html(&doc, &PrintLabels::default(), 420));
        let path = print.write_page(&html).unwrap().keep().unwrap();
        let other = print.write_page(&html).unwrap();

        assert!(path.is_absolute());
        assert_eq!(path.parent(), other.parent());
        assert_ne!(path, *other);
        assert_eq!(path.extension(), Some(std::ffi::OsStr::new("html")));
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("message-"));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved, html);
        assert!(saved.contains("default-src 'none'"));
        // One script, ours, named by its hash; the subject's stays text.
        assert!(saved.contains("&lt;script&gt;alert(1)"));
        assert_eq!(saved.matches("<script>").count(), 1);
        assert!(saved.contains(&format!("<script>{PRINT_SCRIPT}</script>")));
        let hash = base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(PRINT_SCRIPT));
        assert_eq!(PRINT_SCRIPT_HASH, format!("sha256-{hash}"));
        assert!(saved.contains(&format!("content=\"default-src 'none'; script-src '{PRINT_SCRIPT_HASH}';")));

        drop(other);
        drop(print);
        assert!(!path.exists());
    }
}
