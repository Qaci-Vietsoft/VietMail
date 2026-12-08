//! The Vietnamese-aware tokenizer shared by indexing and querying.

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// Tokens longer than this are not indexed (base64 blobs, hashes, hostile input).
pub(crate) const MAX_TOKEN_CHARS: usize = 64;

/// Lowercase, strip diacritics (NFD, combining marks removed) and fold `đ` to `d`.
///
/// `"Đơn hàng ĐÃ duyệt"` → `"don hang da duyet"`.
#[must_use]
pub fn normalize(text: &str) -> String {
    text.to_lowercase().nfd().filter(|c| !is_combining_mark(*c)).map(|c| if c == 'đ' { 'd' } else { c }).collect()
}

/// The normalised words of `text`, split on anything that is not a letter or digit. Words
/// longer than 64 characters are dropped.
#[must_use]
pub fn tokenize(text: &str) -> Vec<String> {
    normalize(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && w.chars().count() <= MAX_TOKEN_CHARS)
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn vietnamese_diacritics_and_d_stroke_fold() {
        assert_eq!(normalize("Đơn hàng tháng 12 đã duyệt"), "don hang thang 12 da duyet");
        assert_eq!(normalize("HỢP ĐỒNG"), "hop dong");
        assert_eq!(normalize("Nguyễn Thị Ánh"), "nguyen thi anh");
        // Precomposed and decomposed input agree.
        assert_eq!(normalize("e\u{0301}"), normalize("\u{00E9}"));
    }

    #[test]
    fn tokens_split_on_punctuation_and_addresses() {
        assert_eq!(tokenize("ketoan@company.example"), ["ketoan", "company", "example"]);
        assert_eq!(tokenize("[Newsletter] Tuần 48!"), ["newsletter", "tuan", "48"]);
        assert!(tokenize(&"a".repeat(65)).is_empty());
    }

    proptest! {
        #[test]
        fn tokens_are_normalised_and_bounded(s in any::<String>()) {
            for t in tokenize(&s) {
                prop_assert!(!t.is_empty() && t.chars().count() <= MAX_TOKEN_CHARS);
                prop_assert_eq!(normalize(&t), t.clone());
                prop_assert!(!t.contains('đ'));
            }
        }
    }
}
