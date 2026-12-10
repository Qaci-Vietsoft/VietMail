//! Comparison of mailbox label names and conversion to portable IMAP keyword labels.

use unicode_normalization::UnicodeNormalization;
use vietmail_core_types::{ErrorCode, InputField, Keyword};

/// Prefix of label keywords.
pub const LABEL_PREFIX: &str = "vm-label-";
/// Longest slug kept (the whole keyword stays far below JMAP's 255).
const MAX_SLUG: usize = 200;

/// Comparison key for mailbox labels. Preserve accents while matching case and canonical
/// Unicode equivalents.
#[must_use]
pub fn normalize_label_name(name: &str) -> String {
    name.trim().chars().flat_map(char::to_lowercase).nfc().collect()
}

/// `"Quan trọng"` → `vm-label-quan-trong`.
///
/// # Errors
/// `invalid_input { keyword }` when the name has no letter or digit at all.
pub fn label_keyword(display_name: &str) -> Result<Keyword, ErrorCode> {
    let mut slug = String::with_capacity(display_name.len());
    let mut dash = false;
    for c in display_name.nfd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)) {
        let c = match c {
            'đ' | 'Đ' => 'd',
            c => c.to_ascii_lowercase(),
        };
        if c.is_ascii_alphanumeric() {
            if dash && !slug.is_empty() {
                slug.push('-');
            }
            dash = false;
            slug.push(c);
        } else {
            dash = true;
        }
        if slug.len() >= MAX_SLUG {
            break;
        }
    }
    if slug.is_empty() {
        return Err(ErrorCode::InvalidInput { field: InputField::Keyword });
    }
    Keyword::new(&format!("{LABEL_PREFIX}{slug}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// folders-labels-rules › Gắn nhãn Unicode trên IMAP thường.
    #[test]
    fn vietnamese_labels_become_ascii_keywords() {
        assert_eq!(label_keyword("Quan trọng").unwrap().as_str(), "vm-label-quan-trong");
        assert_eq!(label_keyword("Tài chính / Đối tác").unwrap().as_str(), "vm-label-tai-chinh-doi-tac");
        assert_eq!(label_keyword("  [Dự án] 2026!! ").unwrap().as_str(), "vm-label-du-an-2026");
        assert!(label_keyword("★★").is_err());
        assert!(label_keyword("").is_err());
    }

    #[test]
    fn mailbox_label_names_compare_case_and_canonical_unicode_without_losing_accents() {
        assert_eq!(normalize_label_name("  DU\u{031b}\u{0323} A\u{0301}N  "), "dự án");
        assert_ne!(normalize_label_name("Dự án"), normalize_label_name("Du an"));
    }

    proptest! {
        #[test]
        fn any_name_yields_a_valid_ascii_keyword_or_an_error(name in "\\PC{0,300}") {
            if let Ok(k) = label_keyword(&name) {
                prop_assert!(k.as_str().is_ascii() && k.as_str().starts_with(LABEL_PREFIX));
                prop_assert!(!k.as_str().ends_with('-'));
            }
        }
    }
}
