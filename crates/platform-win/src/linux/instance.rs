//! One window per data directory on Linux. The first process keeps an exclusive lock on the
//! launch marker for the life of the window; every path to the directory (symlinks included)
//! reaches the same file, so it meets the same lock. The store's own LOCK remains authoritative.
//!
//! A later launch asks the running one to show its window through a socket in the abstract
//! namespace, named after the marker file: it leaves nothing on disk and ends with the process.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read as _, Write as _};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

const SHOW: &[u8; 4] = b"show";
const SHOWN: &[u8; 2] = b"ok";

static SHOW_WINDOW: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

/// The desktop decides whether the running window gets the focus or only asks for attention.
pub enum Launch {
    Primary(File),
    Activated,
    Unavailable,
}

/// `show` brings the window forward: for a later launch, or a notification that was clicked.
pub fn on_show(show: impl Fn() + Send + 'static) {
    if let Ok(mut slot) = SHOW_WINDOW.lock() {
        *slot = Some(Box::new(show));
    }
}

/// `false` while there is no window yet.
pub(crate) fn show_window() -> bool {
    let Ok(show) = SHOW_WINDOW.lock() else { return false };
    show.as_ref().map(|show| show()).is_some()
}

/// # Errors
/// Returns the OS error if the profile cannot hold the launch marker.
pub fn enter(dir: &Path) -> io::Result<Launch> {
    let marker = dir.join("desktop.pid");
    // Not truncated before the lock is ours: the PID in it belongs to the process that holds it.
    let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(marker)?;
    let address = address(&file)?;
    match file.try_lock() {
        Ok(()) => {
            file.set_len(0)?;
            writeln!(file, "{}", std::process::id())?;
            // Without the socket a later launch only says that VietMail is already open.
            if let Ok(listener) = UnixListener::bind_addr(&address) {
                std::thread::spawn(move || listener.incoming().flatten().for_each(|stream| drop(answer(stream))));
            }
            Ok(Launch::Primary(file))
        }
        Err(TryLockError::WouldBlock) => Ok(if ask(&address).is_ok() { Launch::Activated } else { Launch::Unavailable }),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

fn address(marker: &File) -> io::Result<SocketAddr> {
    let file = marker.metadata()?;
    SocketAddr::from_abstract_name(format!("vn.vietsoft.vietmail-{}-{}", file.dev(), file.ino()))
}

fn answer(mut stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut request = [0; SHOW.len()];
    stream.read_exact(&mut request)?;
    if request == *SHOW && show_window() { stream.write_all(SHOWN) } else { Ok(()) }
}

fn ask(address: &SocketAddr) -> io::Result<()> {
    let mut stream = UnixStream::connect_addr(address)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(SHOW)?;
    let mut reply = [0; SHOWN.len()];
    stream.read_exact(&mut reply)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn aliases_share_one_window_which_a_later_launch_brings_forward() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(root.path(), &alias).unwrap();
        std::fs::write(root.path().join("desktop.pid"), "999999999 left over from a longer line\n").unwrap();

        let primary = enter(root.path()).unwrap();
        assert!(matches!(primary, Launch::Primary(_)));
        let own = format!("{}\n", std::process::id());
        assert_eq!(std::fs::read_to_string(root.path().join("desktop.pid")).unwrap(), own);
        // No window to bring forward yet.
        assert!(matches!(enter(&alias).unwrap(), Launch::Unavailable));

        let shown = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&shown);
        on_show(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        assert!(matches!(enter(&alias).unwrap(), Launch::Activated));
        assert!(matches!(enter(&child.join("..")).unwrap(), Launch::Activated));
        assert_eq!(shown.load(Ordering::SeqCst), 2);
        assert_eq!(std::fs::read_to_string(root.path().join("desktop.pid")).unwrap(), own);

        assert!(matches!(enter(&child).unwrap(), Launch::Primary(_)), "another profile is independent");
        drop(primary);
        assert!(matches!(enter(&alias).unwrap(), Launch::Primary(_)));
    }
}
