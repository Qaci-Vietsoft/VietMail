//! Handing a link or a file to the desktop's default program.

use std::ffi::OsStr;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long `xdg-open` has to say that it failed. On some desktops it stays until the program it
/// started ends, which is no failure.
const PATIENCE: Duration = Duration::from_millis(500);

/// `target` must not start with `-` (a validated URL or an absolute path).
pub(crate) fn open(target: &OsStr) -> bool {
    let mut command = Command::new("xdg-open");
    // A process group of its own: Ctrl+C in VietMail's terminal does not end the browser.
    command.arg(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    let Ok(mut child) = command.spawn() else { return false };
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return false,
        }
    }
    // Collects it when it ends.
    std::thread::spawn(move || child.wait());
    true
}
