//! Hostile attachment file names: the one sanitiser and the one dangerous-extension list
//! (single source of truth, design §9; spam-phishing-defense spec).
//!
//! A [`SafeFileName`] can only be obtained through [`SafeFileName::sanitize`], so every adapter
//! that writes to disk (`ports::AttachmentFileWriter`) receives an already-safe name.

use serde::{Deserialize, Serialize};

/// Extensions that must never be opened directly (spam-phishing-defense spec, unified list).
pub const DANGEROUS_EXTENSIONS: &[&str] = &[
    "exe", "bat", "cmd", "ps1", "vbs", "js", "jse", "lnk", "iso", "scr", "html", "htm", "svg", "hta", "msi", "jar",
    "wsf", "cpl", "chm", "vhd", "vhdx", "img", "one", "xll", "reg", "docm", "xlsm", "pptm",
];

/// Longest sanitised name, in characters (NTFS allows 255 UTF-16 units per component).
const MAX_NAME_CHARS: usize = 200;
/// Longest extension kept intact when a name is shortened.
const MAX_KEPT_EXTENSION_CHARS: usize = 16;
/// Used when nothing usable is left.
const FALLBACK_NAME: &str = "attachment";

/// Windows device names, reserved with any extension (`CON.txt` opens the console).
const RESERVED_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8",
    "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// A file name that is safe to create inside a chosen directory on Windows.
///
/// Guarantees: one path component (no `/`, `\`, `..`), no NTFS stream separator `:`, no other
/// character Windows forbids (`<>"|?*`), no control or bidirectional-override characters (RTLO
/// `U+202E` and friends), no trailing dot or space, not a reserved device name, not empty,
/// at most 200 characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SafeFileName(String);

impl SafeFileName {
    /// Sanitises an untrusted name taken from a MIME header.
    #[must_use]
    pub fn sanitize(raw: &str) -> Self {
        // Path traversal: keep only the last component, whatever separator the sender used.
        let base = raw.rsplit(['/', '\\']).next().unwrap_or_default();

        let mut cleaned = String::with_capacity(base.len());
        for c in base.chars() {
            if c.is_control() || is_invisible_or_bidi(c) {
                continue;
            }
            if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                cleaned.push('_');
            } else {
                cleaned.push(c);
            }
        }

        let mut name = trim_edges(&cleaned).to_owned();
        if name.chars().count() > MAX_NAME_CHARS {
            name = shorten(&name);
        }
        if name.is_empty() {
            name = FALLBACK_NAME.to_owned();
        }
        if is_reserved_device_name(&name) {
            name.insert(0, '_');
        }
        Self(name)
    }

    /// The sanitised name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SafeFileName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The dangerous extension `name` ends with, if any (case-insensitive).
///
/// Only the final extension decides what Windows runs; `invoice.pdf.exe` ends with `exe`.
/// Double-extension and magic-byte classification build on this in the `link` crate (task 2.5).
#[must_use]
pub fn dangerous_extension(name: &str) -> Option<&'static str> {
    let trimmed = trim_edges(name);
    let (_, ext) = trimmed.rsplit_once('.')?;
    DANGEROUS_EXTENSIONS.iter().copied().find(|d| d.eq_ignore_ascii_case(ext))
}

/// Leading whitespace, and the trailing dots and spaces that Windows silently strips (which
/// would turn `evil.exe.` into `evil.exe` after our checks), are removed.
fn trim_edges(s: &str) -> &str {
    s.trim_start().trim_end_matches(|c: char| c == '.' || c.is_whitespace())
}

/// Characters that hide or reorder what the user reads: bidi embeddings/overrides/isolates
/// (RTLO `U+202E` turns `fdp.exe` into what looks like `exe.pdf`), marks and zero-widths.
fn is_invisible_or_bidi(c: char) -> bool {
    matches!(c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

fn is_reserved_device_name(name: &str) -> bool {
    // Windows ignores everything from the first dot, and trailing spaces before it.
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    RESERVED_DEVICE_NAMES.iter().any(|r| r.eq_ignore_ascii_case(stem) || r.to_uppercase() == stem.to_uppercase())
}

/// Cuts a long name to [`MAX_NAME_CHARS`], keeping a short extension intact.
fn shorten(name: &str) -> String {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| !e.is_empty() && e.chars().count() <= MAX_KEPT_EXTENSION_CHARS);
    let shortened = match ext {
        Some(ext) => {
            let keep = MAX_NAME_CHARS.saturating_sub(ext.chars().count() + 1);
            let stem: String = name.chars().take(keep).collect();
            format!("{}.{ext}", trim_edges(&stem))
        }
        None => name.chars().take(MAX_NAME_CHARS).collect(),
    };
    trim_edges(&shortened).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn s(raw: &str) -> String {
        SafeFileName::sanitize(raw).as_str().to_owned()
    }

    #[test]
    fn rtlo_is_removed_revealing_the_real_extension() {
        let name = s("invoice\u{202E}fdp.exe");
        assert_eq!(name, "invoicefdp.exe");
        assert_eq!(dangerous_extension(&name), Some("exe"));
    }

    #[test]
    fn path_traversal_keeps_only_the_last_component() {
        assert_eq!(s("..\\..\\Windows\\System32\\evil.dll"), "evil.dll");
        assert_eq!(s("../../etc/passwd"), "passwd");
        assert_eq!(s(".."), "attachment");
        assert_eq!(s("dir/"), "attachment");
    }

    #[test]
    fn reserved_device_names_are_renamed() {
        assert_eq!(s("CON.txt"), "_CON.txt");
        assert_eq!(s("nul"), "_nul");
        assert_eq!(s("com1.log"), "_com1.log");
        assert_eq!(s("LPT9"), "_LPT9");
        assert_eq!(s("CON .txt"), "_CON .txt");
        assert_eq!(s("console.txt"), "console.txt");
    }

    #[test]
    fn ads_colon_and_windows_specials_are_replaced() {
        assert_eq!(s("report.txt:hidden.exe"), "report.txt_hidden.exe");
        assert_eq!(s("a<b>c|d?e*f\"g"), "a_b_c_d_e_f_g");
    }

    #[test]
    fn trailing_dots_and_spaces_are_trimmed() {
        assert_eq!(s("evil.exe. . "), "evil.exe");
        assert_eq!(s("   name.pdf"), "name.pdf");
        assert_eq!(s(" . . "), "attachment");
    }

    #[test]
    fn long_names_keep_their_extension() {
        let long = format!("{}.pdf", "a".repeat(500));
        let out = s(&long);
        assert_eq!(out.chars().count(), MAX_NAME_CHARS);
        assert!(out.ends_with(".pdf"));
    }

    #[test]
    fn vietnamese_names_survive_untouched() {
        assert_eq!(s("Báo cáo tháng 12 – Đơn hàng.pdf"), "Báo cáo tháng 12 – Đơn hàng.pdf");
    }

    #[test]
    fn dangerous_extension_uses_the_final_extension_case_insensitively() {
        assert_eq!(dangerous_extension("hoa_don.pdf.EXE"), Some("exe"));
        assert_eq!(dangerous_extension("macro.docm"), Some("docm"));
        assert_eq!(dangerous_extension("baocao.pdf"), None);
        assert_eq!(dangerous_extension("noext"), None);
        assert_eq!(dangerous_extension("trick.exe. "), Some("exe"));
        assert_eq!(DANGEROUS_EXTENSIONS.len(), 28);
    }

    proptest! {
        #[test]
        fn any_input_yields_a_safe_name(raw in any::<String>()) {
            let out = SafeFileName::sanitize(&raw);
            let n = out.as_str();
            prop_assert!(!n.is_empty());
            prop_assert!(n.chars().count() <= MAX_NAME_CHARS + 1);
            prop_assert!(!n.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*']));
            prop_assert!(!n.chars().any(|c| c.is_control() || is_invisible_or_bidi(c)));
            prop_assert!(!n.ends_with('.') && !n.ends_with(char::is_whitespace));
            prop_assert!(n != "." && n != "..");
            prop_assert!(!is_reserved_device_name(n));
        }
    }
}
