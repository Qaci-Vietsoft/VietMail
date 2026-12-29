//! Folders of the Windows user.
#![allow(unsafe_code)]

use std::path::PathBuf;

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

/// "Tải xuống", wherever the user moved it.
#[must_use]
pub fn downloads() -> Option<PathBuf> {
    // SAFETY: a plain query for the current user; on success the string is ours to free.
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) }.ok()?;
    // SAFETY: `path` is a NUL-terminated string allocated by COM; it is freed exactly once here.
    let text = unsafe {
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text
    };
    text.map(PathBuf::from).filter(|p| p.is_dir())
}
