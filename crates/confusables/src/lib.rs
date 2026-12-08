//! `vietmail-confusables` (layer L0): Unicode TR39 confusable skeletons for homograph detection
//! (task 2.5, spam-phishing-defense spec).
//!
//! Two strings that render alike (`paypal` in Latin, `pаypal` with a Cyrillic `а`, `paypa1`)
//! share a skeleton. Comparing skeletons of a sender domain against known domains reveals
//! look-alikes without a curated block list.
#![forbid(unsafe_code)]

use unicode_security::confusable_detection;

/// The TR39 skeleton of `s`, case-folded so that `PayPal` and `paypal` agree.
///
/// TR39 skeletons are defined over NFD and map each character to its prototype; lowercasing
/// first keeps the comparison case-insensitive like DNS itself.
#[must_use]
pub fn skeleton(s: &str) -> String {
    let lowered = s.to_lowercase();
    confusable_detection::skeleton(&lowered).collect::<String>().to_lowercase()
}

/// Whether `a` and `b` are visually confusable (same skeleton) while being different strings.
#[must_use]
pub fn is_confusable_with(a: &str, b: &str) -> bool {
    let (la, lb) = (a.to_lowercase(), b.to_lowercase());
    la != lb && skeleton(&la) == skeleton(&lb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn cyrillic_a_matches_latin_a() {
        assert!(is_confusable_with("p\u{0430}ypal.com", "paypal.com"));
        assert_eq!(skeleton("p\u{0430}ypal.com"), skeleton("paypal.com"));
    }

    #[test]
    fn digit_one_imitates_lowercase_l() {
        assert!(is_confusable_with("paypa1.com", "paypal.com"));
    }

    #[test]
    fn identical_or_case_variants_are_not_confusables() {
        assert!(!is_confusable_with("paypal.com", "paypal.com"));
        assert!(!is_confusable_with("PayPal.com", "paypal.com"));
        assert!(!is_confusable_with("example.com", "paypal.com"));
    }

    #[test]
    fn vietnamese_text_is_handled() {
        assert_eq!(skeleton("Đơn"), skeleton("đơn"));
        assert!(!is_confusable_with("hóa-đơn.vn", "hóa-đơn.vn"));
    }

    proptest! {
        #[test]
        fn a_string_is_never_confusable_with_itself(s in any::<String>()) {
            prop_assert!(!is_confusable_with(&s, &s));
        }
    }
}
