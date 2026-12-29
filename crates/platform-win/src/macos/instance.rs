//! One window per data directory on macOS. The first process keeps an exclusive lock on the launch
//! marker for the life of the window; every path to the directory (symlinks included) reaches the
//! same file, so it meets the same lock. The store's own LOCK remains authoritative.
//!
//! Finder and the Dock already return to the running app. This covers the other ways to start it:
//! V-Launcher, `open -n` and the command line.
#![allow(unsafe_code)]

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::Path;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRequestUserAttentionType,
    NSRunningApplication,
};
use objc2_foundation::{NSDistributedNotificationCenter, NSNotification, NSOperationQueue, NSString, ns_string};

/// macOS may refuse to give the running window the focus; its Dock icon then bounces instead.
pub enum Launch {
    Primary(File),
    Activated,
    Unavailable,
}

/// # Errors
/// Returns the OS error if the profile cannot hold the launch marker.
pub fn enter(dir: &Path) -> io::Result<Launch> {
    let marker = dir.join("desktop.pid");
    // Not truncated before the lock is ours: the PID in it belongs to the process that holds it.
    let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&marker)?;
    match file.try_lock() {
        Ok(()) => {
            file.set_len(0)?;
            writeln!(file, "{}", std::process::id())?;
            show_when_asked();
            Ok(Launch::Primary(file))
        }
        Err(TryLockError::WouldBlock) => {
            let pid = std::fs::read_to_string(marker).ok().and_then(|s| s.trim().parse().ok());
            Ok(if pid.is_some_and(activate) { Launch::Activated } else { Launch::Unavailable })
        }
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// The broadcast that asks the VietMail whose PID it carries to show its windows.
fn show_request() -> &'static NSString {
    ns_string!("vn.vietsoft.vietmail.show")
}

/// Brings the VietMail running as `pid` forward; `false` when there is no such app.
fn activate(pid: i32) -> bool {
    autoreleasepool(|_| {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else { return false };
        // A leftover PID may belong to another program by now.
        let program = app.executableURL().and_then(|url| url.lastPathComponent()).map(|name| name.to_string());
        let own = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        if app.isTerminated()
            || app.activationPolicy() != NSApplicationActivationPolicy::Regular
            || program.is_none()
            || program != own
        {
            return false;
        }
        // Activation alone leaves a window that is in the Dock where it is.
        // SAFETY: the name and the PID are strings and there is no user info.
        unsafe {
            NSDistributedNotificationCenter::defaultCenter().postNotificationName_object_userInfo_deliverImmediately(
                show_request(),
                Some(&NSString::from_str(&pid.to_string())),
                None,
                true,
            );
        }
        app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
    })
}

/// Lets a later launch show this process's windows. Such broadcasts reach the main run loop, so
/// only the window's process (started on the main thread) listens.
fn show_when_asked() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    autoreleasepool(|_| {
        let block = RcBlock::new(|_: NonNull<NSNotification>| {
            if let Some(mtm) = MainThreadMarker::new() {
                show_windows(mtm);
                // One bounce of the Dock icon if macOS keeps the focus where it is; none once active.
                NSApplication::sharedApplication(mtm)
                    .requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
            }
        });
        let own_pid = NSString::from_str(&std::process::id().to_string());
        // SAFETY: the sender filter is a string, as distributed notifications require; the block
        // captures nothing and runs on the main queue.
        let observer = unsafe {
            NSDistributedNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(show_request()),
                Some(&own_pid),
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
        };
        // Listens until the process ends.
        std::mem::forget(observer);
    });
}

/// Takes this app's windows out of the Dock and brings them forward. Only once the window's event
/// loop runs: it must be the one to create the `NSApplication`.
pub(crate) fn show_windows(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    for window in app.windows().iter() {
        if window.isMiniaturized() {
            window.deminiaturize(None);
        }
    }
    NSRunningApplication::currentApplication().activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn aliases_share_one_writer_and_a_different_profile_is_independent() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(root.path(), &alias).unwrap();
        let primary = enter(root.path()).unwrap();
        assert!(matches!(primary, Launch::Primary(_)));
        // The test process holds the lock but has no window to bring forward.
        assert!(matches!(enter(&child.join("..")).unwrap(), Launch::Unavailable));
        assert!(matches!(enter(&alias).unwrap(), Launch::Unavailable));
        assert!(matches!(enter(&child).unwrap(), Launch::Primary(_)));
        drop(primary);
        assert!(matches!(enter(&alias).unwrap(), Launch::Primary(_)));
    }

    #[test]
    fn a_refused_launch_leaves_the_running_process_id_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("desktop.pid");
        std::fs::write(&marker, "999999999 left over from a longer line\n").unwrap();
        let _primary = enter(dir.path()).unwrap();
        let own = format!("{}\n", std::process::id());
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), own);
        assert!(matches!(enter(dir.path()).unwrap(), Launch::Unavailable));
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), own);
    }
}
