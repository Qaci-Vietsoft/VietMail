//! Windows shares the same file object across directory aliases (including junctions).
//! Keep a write handle for the life of the window. The store's own LOCK remains authoritative.
#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, HWND, LPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SMTO_ABORTIFHUNG, SW_RESTORE, SendMessageTimeoutW, SetForegroundWindow, ShowWindowAsync, WM_NULL,
};

/// A responsive window may need to attract attention via the taskbar instead of taking focus.
pub enum Launch {
    Primary(File),
    Activated,
    Unavailable,
}

/// # Errors
/// Returns the OS error if the profile cannot hold the launch marker.
pub fn enter(dir: &Path) -> io::Result<Launch> {
    let marker = dir.join("desktop.pid");
    // FILE_SHARE_READ lets a second process read the PID, but denies a second writer.
    match OpenOptions::new().write(true).create(true).truncate(true).share_mode(1).open(&marker) {
        Ok(mut file) => {
            writeln!(file, "{}", std::process::id())?;
            Ok(Launch::Primary(file))
        }
        Err(e) if e.raw_os_error() == i32::try_from(ERROR_SHARING_VIOLATION).ok() => {
            let pid = std::fs::read_to_string(marker).ok().and_then(|s| s.trim().parse().ok());
            Ok(if pid.is_some_and(activate) { Launch::Activated } else { Launch::Unavailable })
        }
        Err(e) => Err(e),
    }
}

struct Search {
    pid: u32,
    window: HWND,
}

unsafe extern "system" fn find_window(hwnd: HWND, data: LPARAM) -> i32 {
    let mut pid = 0;
    let mut title = [0_u16; 128];
    // SAFETY: EnumWindows calls synchronously with our live Search pointer. The output
    // buffers are writable and the length passed to GetWindowTextW includes the NUL.
    unsafe {
        let search = &mut *(data as *mut Search);
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == search.pid && IsWindowVisible(hwnd) != 0 {
            GetWindowTextW(hwnd, title.as_mut_ptr(), 128);
            if String::from_utf16_lossy(&title).starts_with("VietMail") {
                search.window = hwnd;
                return 0;
            }
        }
    }
    1
}

pub(crate) fn activate(pid: u32) -> bool {
    let mut search = Search { pid, window: std::ptr::null_mut() };
    // SAFETY: Enumeration is synchronous. WM_NULL passes no pointers. Window APIs
    // validate the handle even if the target closes between enumeration and use.
    unsafe {
        EnumWindows(Some(find_window), std::ptr::addr_of_mut!(search) as LPARAM);
        let hwnd = search.window;
        if hwnd.is_null() || SendMessageTimeoutW(hwnd, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, 1200, std::ptr::null_mut()) == 0 {
            return false;
        }
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd) == 0 {
            // Windows can deny foreground permission even for a responsive window.
            // FlashWindowEx reads this stack structure synchronously.
            FlashWindowEx(&FLASHWINFO {
                cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                hwnd,
                dwFlags: FLASHW_TRAY,
                uCount: 3,
                dwTimeout: 0,
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_share_one_writer_and_a_different_profile_is_independent() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let primary = enter(root.path()).unwrap();
        assert!(matches!(primary, Launch::Primary(_)));
        assert!(matches!(enter(&child.join("..")).unwrap(), Launch::Unavailable));
        assert!(matches!(enter(&child).unwrap(), Launch::Primary(_)));
        drop(primary);
        assert!(matches!(enter(root.path()).unwrap(), Launch::Primary(_)));
    }
}
