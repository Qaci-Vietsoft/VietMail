//! Whether an attachment may be opened directly: name, magic bytes, ZIP entries, and the
//! encryption of archives.

use vietmail_core_types::{
    AttachmentBlockReason, ErrorCode, InputField, SafeFileName, SuiteApp, dangerous_extension, suite_app_for,
};

use crate::archive::{self, ArchiveFormat, read_u16};

/// Longest extension still treated as a "decoy" in front of a dangerous one (`.pdf`, `.docx`).
const MAX_DECOY_EXTENSION_CHARS: usize = 5;
/// ZIP entries inspected at most (a hostile archive may claim millions).
const MAX_ZIP_ENTRIES: usize = 65_536;
/// How far into a file text sniffing looks for an `<svg` root.
const SNIFF_WINDOW: usize = 1024;

/// What the first bytes of a file say it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContentKind {
    /// Windows PE (`MZ`).
    WindowsExecutable,
    /// ELF.
    Elf,
    /// Mach-O (thin or fat).
    MachO,
    /// `#!` script.
    Shebang,
    Html,
    Svg,
    Zip,
    /// RAR 4 or RAR 5.
    Rar,
    SevenZip,
    Pdf,
    Png,
    Jpeg,
    Gif,
    WebP,
    Unknown,
}

impl ContentKind {
    /// Code that runs, or a document that runs script, when opened.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::WindowsExecutable | Self::Elf | Self::MachO | Self::Shebang | Self::Html | Self::Svg)
    }
}

/// Classifies content by magic bytes (and, for markup, its leading text).
#[must_use]
pub fn sniff(bytes: &[u8]) -> ContentKind {
    const MACHO: [[u8; 4]; 5] = [
        [0xFE, 0xED, 0xFA, 0xCE],
        [0xFE, 0xED, 0xFA, 0xCF],
        [0xCE, 0xFA, 0xED, 0xFE],
        [0xCF, 0xFA, 0xED, 0xFE],
        [0xCA, 0xFE, 0xBA, 0xBE],
    ];
    if bytes.starts_with(b"MZ") {
        return ContentKind::WindowsExecutable;
    }
    if bytes.starts_with(b"\x7FELF") {
        return ContentKind::Elf;
    }
    if MACHO.iter().any(|m| bytes.starts_with(m)) {
        return ContentKind::MachO;
    }
    if bytes.starts_with(b"#!") {
        return ContentKind::Shebang;
    }
    match ArchiveFormat::sniff(bytes) {
        Some(ArchiveFormat::Zip) => return ContentKind::Zip,
        Some(ArchiveFormat::Rar4 | ArchiveFormat::Rar5) => return ContentKind::Rar,
        Some(ArchiveFormat::SevenZip) => return ContentKind::SevenZip,
        None => {}
    }
    if bytes.starts_with(b"%PDF-") {
        return ContentKind::Pdf;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
        return ContentKind::Png;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return ContentKind::Jpeg;
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return ContentKind::Gif;
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
        return ContentKind::WebP;
    }
    sniff_markup(bytes)
}

/// HTML or SVG text, after an optional BOM and leading whitespace.
fn sniff_markup(bytes: &[u8]) -> ContentKind {
    let window = bytes.get(..SNIFF_WINDOW).unwrap_or(bytes);
    let text = window.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(window);
    let start = text.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(text.len());
    let head: Vec<u8> = text.get(start..).unwrap_or_default().to_ascii_lowercase();
    const HTML_STARTS: [&[u8]; 7] =
        [b"<!doctype html", b"<html", b"<head", b"<body", b"<script", b"<iframe", b"<meta http-equiv"];
    if HTML_STARTS.iter().any(|p| head.starts_with(p)) {
        return ContentKind::Html;
    }
    if head.starts_with(b"<svg") || (head.starts_with(b"<?xml") && contains(&head, b"<svg")) {
        return ContentKind::Svg;
    }
    ContentKind::Unknown
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Why `name` with content `bytes` must not be opened directly, or `None` when it may be.
///
/// Checks, in order: the dangerous extension of the sanitised name (a decoy extension in front
/// makes it [`AttachmentBlockReason::DoubleExtension`]), active content by magic bytes, the
/// entry names of a ZIP archive (central directory and local headers; nested archives are not
/// decompressed) for executables and for macros ([`AttachmentBlockReason::MacroContent`]: a
/// `vbaProject.bin` part of an OOXML file, a `Basic/` library of an ODF file, whatever the
/// extension says), then the encryption of a ZIP, RAR or 7z archive
/// ([`AttachmentBlockReason::PasswordProtectedArchive`]).
#[must_use]
pub fn classify_attachment(name: &str, bytes: &[u8]) -> Option<AttachmentBlockReason> {
    // Sanitising first removes RTLO and trailing dots that would hide the real extension.
    let safe = SafeFileName::sanitize(name);
    if let Some(ext) = dangerous_extension(safe.as_str()) {
        let extension = ext.to_owned();
        return Some(if has_decoy_extension(safe.as_str()) {
            AttachmentBlockReason::DoubleExtension { extension }
        } else {
            AttachmentBlockReason::DangerousExtension { extension }
        });
    }
    let kind = sniff(bytes);
    if kind.is_active() {
        return Some(AttachmentBlockReason::ExecutableContent);
    }
    if kind == ContentKind::Zip {
        let executable = zip_entry_names(bytes).into_iter().find_map(|entry| {
            let entry_name = SafeFileName::sanitize(&String::from_utf8_lossy(&entry));
            dangerous_extension(entry_name.as_str())
                .map(|ext| AttachmentBlockReason::ArchiveContainsExecutable { entry_extension: ext.to_owned() })
        });
        if executable.is_some() {
            return executable;
        }
        if zip_entry_names(bytes).iter().any(|entry| is_macro_entry(entry)) {
            return Some(AttachmentBlockReason::MacroContent);
        }
    }
    ArchiveFormat::sniff(bytes)
        .filter(|format| archive::is_encrypted(*format, bytes))
        .map(|_| AttachmentBlockReason::PasswordProtectedArchive)
}

/// [`classify_attachment`] as the error the engine returns for "open directly".
///
/// # Errors
/// [`ErrorCode::DangerousAttachmentBlocked`] with the classification reason.
pub fn ensure_safe_to_open(name: &str, bytes: &[u8]) -> Result<(), ErrorCode> {
    match classify_attachment(name, bytes) {
        Some(reason) => Err(ErrorCode::DangerousAttachmentBlocked { reason }),
        None => Ok(()),
    }
}

/// The VietSoft Suite application that may open `name` directly: [`ensure_safe_to_open`], then
/// the content must be what the extension promises (OOXML/ODF are ZIP packages, PDF starts with
/// `%PDF-`).
///
/// # Errors
/// [`ErrorCode::DangerousAttachmentBlocked`] (`content_mismatch` for a wrong magic number);
/// `invalid_input{attachment}` when no Suite application opens this kind of file.
pub fn suite_app_to_open(name: &str, bytes: &[u8]) -> Result<SuiteApp, ErrorCode> {
    ensure_safe_to_open(name, bytes)?;
    let safe = SafeFileName::sanitize(name);
    let app = suite_app_for(safe.as_str()).ok_or(ErrorCode::InvalidInput { field: InputField::Attachment })?;
    let expected = if app == SuiteApp::VietPdf { ContentKind::Pdf } else { ContentKind::Zip };
    if sniff(bytes) != expected {
        let extension = safe.as_str().rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        return Err(ErrorCode::DangerousAttachmentBlocked { reason: AttachmentBlockReason::ContentMismatch { extension } });
    }
    Ok(app)
}

/// A macro project inside an office package: OOXML `vbaProject.bin` (any folder), ODF `Basic/`.
fn is_macro_entry(entry: &[u8]) -> bool {
    let name = entry.to_ascii_lowercase();
    name.ends_with(b"vbaproject.bin") || name.starts_with(b"basic/")
}

/// `hoa_don.pdf.exe`: a short extension sits in front of the final one.
fn has_decoy_extension(name: &str) -> bool {
    let Some((stem, _)) = name.rsplit_once('.') else { return false };
    stem.rsplit_once('.').is_some_and(|(before, decoy)| {
        !before.is_empty()
            && !decoy.is_empty()
            && decoy.chars().count() <= MAX_DECOY_EXTENSION_CHARS
            && decoy.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// Every file name recorded in a ZIP, from central-directory and local-header records alike,
/// found by scanning for their signatures. A scan (rather than trusting the end-of-central-
/// directory record) also covers ZIP64, truncated archives and names that differ between the
/// two record kinds, which is how archives hide entries from one extractor or another.
fn zip_entry_names(bytes: &[u8]) -> Vec<Vec<u8>> {
    const CENTRAL: &[u8] = b"PK\x01\x02";
    const LOCAL: &[u8] = b"PK\x03\x04";
    let mut names = Vec::new();
    let mut i = 0usize;
    while i + 4 <= bytes.len() && names.len() < MAX_ZIP_ENTRIES {
        let sig = bytes.get(i..i + 4);
        let (len_at, name_at) = if sig == Some(CENTRAL) {
            (28, 46)
        } else if sig == Some(LOCAL) {
            (26, 30)
        } else {
            i += 1;
            continue;
        };
        let name = read_u16(bytes, i + len_at)
            .and_then(|len| bytes.get(i + name_at..i + name_at + usize::from(len)))
            .filter(|n| !n.is_empty());
        if let Some(name) = name {
            names.push(name.to_vec());
        }
        i += 4;
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A minimal stored ZIP with one entry, local header + central directory + EOCD.
    fn zip_with(entry: &str) -> Vec<u8> {
        let name = entry.as_bytes();
        let n = u16::try_from(name.len()).unwrap().to_le_bytes();
        let mut z = Vec::new();
        z.extend_from_slice(b"PK\x03\x04\x14\x00\x00\x00\x00\x00\x00\x00\x00\x00");
        z.extend_from_slice(&[0; 12]); // crc, sizes
        z.extend_from_slice(&n);
        z.extend_from_slice(&[0, 0]);
        z.extend_from_slice(name);
        let cd = z.len();
        z.extend_from_slice(b"PK\x01\x02\x14\x00\x14\x00\x00\x00\x00\x00\x00\x00\x00\x00");
        z.extend_from_slice(&[0; 12]);
        z.extend_from_slice(&n);
        z.extend_from_slice(&[0; 12]); // extra, comment, disk, attrs
        z.extend_from_slice(&[0; 4]); // local header offset
        z.extend_from_slice(name);
        let cd_len = u32::try_from(z.len() - cd).unwrap().to_le_bytes();
        z.extend_from_slice(b"PK\x05\x06\x00\x00\x00\x00\x01\x00\x01\x00");
        z.extend_from_slice(&cd_len);
        z.extend_from_slice(&u32::try_from(cd).unwrap().to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        z
    }

    #[test]
    fn office_files_open_in_their_suite_app_only_when_the_content_matches() {
        assert_eq!(suite_app_to_open("hop_dong.docx", &zip_with("word/document.xml")), Ok(SuiteApp::VietWord));
        assert_eq!(suite_app_to_open("huong_dan.pdf", b"%PDF-1.7\n"), Ok(SuiteApp::VietPdf));
        assert_eq!(suite_app_to_open("so_lieu.ods", &zip_with("content.xml")), Ok(SuiteApp::VietCell));
        let mismatch = |ext: &str| {
            Err(ErrorCode::DangerousAttachmentBlocked {
                reason: AttachmentBlockReason::ContentMismatch { extension: ext.into() },
            })
        };
        assert_eq!(suite_app_to_open("huong_dan.pdf", &zip_with("word/document.xml")), mismatch("pdf"));
        assert_eq!(suite_app_to_open("hop_dong.docx", b"%PDF-1.7"), mismatch("docx"));
        assert_eq!(suite_app_to_open("hop_dong.DOCX", b"{\\rtf1"), mismatch("docx"));
        let macro_blocked = Err(ErrorCode::DangerousAttachmentBlocked { reason: AttachmentBlockReason::MacroContent });
        assert_eq!(suite_app_to_open("hop_dong.docx", &zip_with("word/vbaProject.bin")), macro_blocked);
        assert_eq!(suite_app_to_open("bang.ods", &zip_with("Basic/Standard/Module1.xml")), macro_blocked);
        assert!(matches!(
            suite_app_to_open("bao_cao.docm", &zip_with("word/document.xml")),
            Err(ErrorCode::DangerousAttachmentBlocked { reason: AttachmentBlockReason::DangerousExtension { .. } })
        ));
        assert_eq!(
            suite_app_to_open("anh.png", b"\x89PNG\r\n\x1A\n"),
            Err(ErrorCode::InvalidInput { field: InputField::Attachment })
        );
    }

    #[test]
    fn double_extension_pdf_exe_is_blocked() {
        let r = classify_attachment("hoa_don.pdf.exe", b"MZ\x90\x00");
        assert_eq!(r, Some(AttachmentBlockReason::DoubleExtension { extension: "exe".into() }));
    }

    #[test]
    fn pdf_named_file_with_mz_magic_is_blocked() {
        let r = classify_attachment("baocao.pdf", b"MZ\x90\x00\x03\x00");
        assert_eq!(r, Some(AttachmentBlockReason::ExecutableContent));
        assert_eq!(
            ensure_safe_to_open("baocao.pdf", b"MZ\x90"),
            Err(ErrorCode::DangerousAttachmentBlocked { reason: AttachmentBlockReason::ExecutableContent })
        );
    }

    #[test]
    fn genuine_pdf_opens() {
        assert_eq!(classify_attachment("baocao.pdf", b"%PDF-1.7\n"), None);
        assert_eq!(ensure_safe_to_open("Báo cáo.pdf", b"%PDF-1.4"), Ok(()));
    }

    #[test]
    fn every_listed_extension_is_blocked_case_insensitively() {
        for ext in vietmail_core_types::DANGEROUS_EXTENSIONS {
            let name = format!("file.{}", ext.to_uppercase());
            assert_eq!(
                classify_attachment(&name, b""),
                Some(AttachmentBlockReason::DangerousExtension { extension: (*ext).to_owned() }),
                "{name}"
            );
        }
    }

    #[test]
    fn rtlo_and_trailing_dots_cannot_hide_the_extension() {
        assert!(classify_attachment("invoice\u{202E}fdp.exe", b"").is_some());
        assert!(classify_attachment("evil.exe. . ", b"").is_some());
    }

    #[test]
    fn active_markup_and_unix_binaries_are_blocked() {
        for content in [&b"\x7FELF\x02"[..], b"#!/bin/sh\n", b"\xEF\xBB\xBF  <!DOCTYPE html><p>", b"<?xml?><svg/>"] {
            assert_eq!(classify_attachment("notes.txt", content), Some(AttachmentBlockReason::ExecutableContent));
        }
        assert_eq!(
            classify_attachment("a.bin", &[0xCF, 0xFA, 0xED, 0xFE]),
            Some(AttachmentBlockReason::ExecutableContent)
        );
    }

    #[test]
    fn zip_with_executable_entry_is_blocked() {
        let r = classify_attachment("tailieu.zip", &zip_with("tai lieu/hop_dong.pdf.exe"));
        assert_eq!(r, Some(AttachmentBlockReason::ArchiveContainsExecutable { entry_extension: "exe".into() }));
        assert_eq!(classify_attachment("tailieu.zip", &zip_with("hop_dong.pdf")), None);
    }

    /// spam-phishing-defense › Cảnh báo và chặn mở trực tiếp tệp nén có đặt mật khẩu.
    #[test]
    fn password_protected_zip_rar_and_7z_are_blocked_from_opening() {
        use crate::archive::tests::{SEVEN_ZIP_AES_HEADER, rar4, rar5, seven_zip, zip};
        let blocked = Some(AttachmentBlockReason::PasswordProtectedArchive);
        for (name, bytes) in [
            ("tai_lieu.zip", zip("hop_dong.pdf", 0x0001, 0)),
            ("tai_lieu.zip", zip("hop_dong.pdf", 0x0000, 99)),
            ("tai_lieu.rar", rar4(0, 0x0004)),
            ("tai_lieu.rar", rar4(0x0080, 0)),
            ("tai_lieu.rar", rar5(true, false)),
            ("tai_lieu.rar", rar5(false, true)),
            ("tai_lieu.7z", seven_zip(SEVEN_ZIP_AES_HEADER)),
        ] {
            assert_eq!(classify_attachment(name, &bytes), blocked, "{name}");
            assert_eq!(
                ensure_safe_to_open(name, &bytes),
                Err(ErrorCode::DangerousAttachmentBlocked { reason: AttachmentBlockReason::PasswordProtectedArchive })
            );
        }
        // The same archives without a password open normally.
        assert_eq!(classify_attachment("tai_lieu.zip", &zip("hop_dong.pdf", 0x0008, 8)), None);
        assert_eq!(classify_attachment("tai_lieu.rar", &rar4(0, 0)), None);
        assert_eq!(classify_attachment("tai_lieu.rar", &rar5(false, false)), None);
        assert_eq!(classify_attachment("tai_lieu.7z", &seven_zip(&[0x01, 0x00])), None);
        // A misleading name does not matter: the magic bytes decide.
        assert_eq!(classify_attachment("anh.jpg", &rar5(true, false)), blocked);
        // An executable entry is reported first, as the more specific reason.
        assert_eq!(
            classify_attachment("a.zip", &zip("setup.exe", 0x0001, 0)),
            Some(AttachmentBlockReason::ArchiveContainsExecutable { entry_extension: "exe".into() })
        );
    }

    #[test]
    fn sniff_recognises_images() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1A\n...."), ContentKind::Png);
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), ContentKind::Jpeg);
        assert_eq!(sniff(b"GIF89a"), ContentKind::Gif);
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), ContentKind::WebP);
        assert_eq!(sniff(b""), ContentKind::Unknown);
        assert_eq!(sniff(b"Rar!\x1A\x07\x00"), ContentKind::Rar);
        assert_eq!(sniff(b"7z\xBC\xAF\x27\x1C\x00\x04"), ContentKind::SevenZip);
    }

    proptest! {
        #[test]
        fn classification_never_panics(name in any::<String>(), bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = classify_attachment(&name, &bytes);
        }

        #[test]
        fn truncated_zip_records_never_panic(cut in 0usize..200) {
            let z = zip_with("a.exe");
            let _ = classify_attachment("a.zip", z.get(..cut.min(z.len())).unwrap_or_default());
        }
    }
}
