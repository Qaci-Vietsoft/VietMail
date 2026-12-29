//! Saving attachments with Mark-of-the-Web (spam-phishing-defense › Hostile Filename
//! Sanitization and Windows Mark-of-the-Web).
//!
//! The file is created new (never over an existing one), inside the chosen directory only, and
//! receives the `Zone.Identifier` stream with `ZoneId=3` (Internet), so that Windows, Office
//! Protected View and SmartScreen treat it as downloaded. A file that cannot be marked (a volume
//! without alternate data streams, such as FAT32) is removed and the save fails: an unmarked
//! file from mail is never left behind.
//!
//! On macOS the same mark is the `com.apple.quarantine` attribute, which Gatekeeper checks before
//! the file is first opened.
//!
//! Linux has no such mark. The file is created without the permission to run, so a program from
//! mail does not start until the user allows it.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use vietmail_core_types::{ErrorCode, IoKind, PlatformService, SafeFileName};
use vietmail_ports::AttachmentFileWriter;

#[cfg(windows)]
/// The `Zone.Identifier` stream content: zone 3, the Internet.
pub const ZONE_IDENTIFIER: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
/// Names tried before giving up (`name.pdf`, `name (1).pdf` … `name (999).pdf`).
const MAX_ATTEMPTS: u32 = 1000;

#[cfg(windows)]
/// The alternate data stream of `path` holding its zone.
#[must_use]
pub fn zone_stream(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(":Zone.Identifier");
    PathBuf::from(s)
}

/// Marks `path` as coming from the Internet; `false` when the volume cannot hold the mark.
#[cfg(windows)]
fn mark(path: &Path) -> bool {
    fs::write(zone_stream(path), ZONE_IDENTIFIER).is_ok()
}

/// Marks `path` as coming from the Internet; `false` when the volume cannot hold the mark.
#[cfg(target_os = "macos")]
fn mark(path: &Path) -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs());
    // Flags 0081 (downloaded, not yet approved by the user); time; the app that saved it.
    std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", &format!("0081;{now:08x};VietMail;")])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Linux has no mark to leave; the file was created without the permission to run.
#[cfg(target_os = "linux")]
fn mark(_: &Path) -> bool {
    true
}

/// `name`, or `stem (n).ext` for `n > 0`, re-sanitised.
fn candidate(name: &SafeFileName, n: u32) -> SafeFileName {
    if n == 0 {
        return name.clone();
    }
    let raw = name.as_str();
    let with_suffix = match raw.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{raw} ({n})"),
    };
    SafeFileName::sanitize(&with_suffix)
}

/// Writes attachments with Mark-of-the-Web.
#[derive(Debug, Clone, Copy, Default)]
pub struct MotwFileWriter;

impl MotwFileWriter {
    fn create_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(path);
            return Err(e);
        }
        Ok(())
    }
}

impl AttachmentFileWriter for MotwFileWriter {
    fn write_attachment(&self, dir: &Path, name: &SafeFileName, bytes: &[u8]) -> Result<PathBuf, ErrorCode> {
        if !fs::metadata(dir).map_err(ErrorCode::from)?.is_dir() {
            return Err(ErrorCode::StorageIo { kind: IoKind::NotFound });
        }
        for n in 0..MAX_ATTEMPTS {
            let path = dir.join(candidate(name, n).as_str());
            // A sanitised name is one component: the file lands directly in `dir`.
            if path.parent() != Some(dir) {
                return Err(ErrorCode::StorageIo { kind: IoKind::PermissionDenied });
            }
            match Self::create_new(&path, bytes) {
                Ok(()) => {
                    if !mark(&path) {
                        let _ = fs::remove_file(&path);
                        return Err(ErrorCode::PlatformFailure { service: PlatformService::MarkOfTheWeb });
                    }
                    return Ok(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(ErrorCode::from(e)),
            }
        }
        Err(ErrorCode::StorageIo { kind: IoKind::Other })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn marked(path: &Path) -> bool {
        fs::read(zone_stream(path)).unwrap() == ZONE_IDENTIFIER
    }

    #[cfg(target_os = "macos")]
    fn marked(path: &Path) -> bool {
        let read = std::process::Command::new("/usr/bin/xattr").args(["-p", "com.apple.quarantine"]).arg(path).output().unwrap();
        read.stdout.starts_with(b"0081;")
    }

    #[cfg(target_os = "linux")]
    fn marked(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).unwrap().permissions().mode() & 0o111 == 0
    }

    /// spam-phishing-defense › Làm sạch tên tệp hostile và ghi Mark-of-the-Web.
    #[test]
    fn hostile_names_are_sanitised_and_saved_files_are_marked() {
        let dir = tempfile::tempdir().unwrap();
        let writer = MotwFileWriter;
        for raw in ["..\\..\\Windows\\evil\u{202E}fdp.exe", "CON.txt", "report.pdf:hidden", "trailing. "] {
            let name = SafeFileName::sanitize(raw);
            let path = writer.write_attachment(dir.path(), &name, b"payload").unwrap();
            assert_eq!(path.parent(), Some(dir.path()), "{raw}");
            assert_eq!(fs::read(&path).unwrap(), b"payload");
            assert!(marked(&path), "{raw}");
            let file_name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(!file_name.contains('\u{202E}') && !file_name.contains(':') && !file_name.eq_ignore_ascii_case("CON.txt"), "{file_name}");
        }
    }

    #[test]
    fn existing_files_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let name = SafeFileName::sanitize("hoa-don.pdf");
        fs::write(dir.path().join("hoa-don.pdf"), b"original").unwrap();
        let writer = MotwFileWriter;
        let p1 = writer.write_attachment(dir.path(), &name, b"new-1").unwrap();
        let p2 = writer.write_attachment(dir.path(), &name, b"new-2").unwrap();
        assert_eq!(p1.file_name().unwrap(), "hoa-don (1).pdf");
        assert_eq!(p2.file_name().unwrap(), "hoa-don (2).pdf");
        assert_eq!(fs::read(dir.path().join("hoa-don.pdf")).unwrap(), b"original");
        assert!(marked(&p2));
    }

    #[test]
    fn missing_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        assert!(MotwFileWriter.write_attachment(&missing, &SafeFileName::sanitize("a.txt"), b"x").is_err());
    }
}
