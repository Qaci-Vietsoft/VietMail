//! `SpellChecker` on the macOS spell checker (`NSSpellChecker`). Vietnamese works when macOS has a
//! Vietnamese dictionary (System Settings › Keyboard › spelling); until then checking is refused as
//! `capability_missing { spell_checker }`, so the app can say where to look.
//!
//! Threads: checks arrive on the engine's threads, never on the main one. Apple's thread safety
//! summary for AppKit lists only `NSCell` and `NSView` (and their descendants) as main thread only
//! and lets other classes be used from any thread, one thread at a time; the AppKit headers tie
//! only the panels and views of `NSSpellChecker` to the main thread. So a check stays on its
//! calling thread, behind one process-wide lock, and neither blocks the window nor waits for it.

#![allow(unsafe_code)]

use std::ops::Range;
use std::sync::{Mutex, PoisonError};

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSSpellChecker;
use objc2_foundation::NSString;
use vietmail_core_types::{ErrorCode, LimitKind, RequiredCapability};
use vietmail_ports::{SpellChecker, SpellDiagnostic, SpellTier, TextSpan};

/// The longest text checked at once (the same bound as `vs-proof-vi`).
const MAX_TEXT: usize = 256 * 1024;
/// Suggestions kept per finding.
const MAX_SUGGESTIONS: usize = 5;
const MISSING: ErrorCode = ErrorCode::CapabilityMissing { capability: RequiredCapability::SpellChecker };
/// The text belongs to no document of the spell checker (no words ignored for one document).
const NO_DOCUMENT: isize = 0;

/// `NSSpellChecker` is one shared object, used by one thread at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The macOS spell checker. Holds no AppKit object: each check runs on the calling thread.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacSpellChecker;

impl MacSpellChecker {
    /// Whether macOS can check `locale` on this machine (it has a dictionary for the language).
    #[must_use]
    pub fn supports(locale: &str) -> bool {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        autoreleasepool(|_| language(&NSSpellChecker::sharedSpellChecker(), locale).is_some())
    }
}

impl SpellChecker for MacSpellChecker {
    fn check(&self, text: &str, locale: &str) -> Result<Vec<SpellDiagnostic>, ErrorCode> {
        if text.len() > MAX_TEXT {
            return Err(ErrorCode::LimitExceeded { limit: LimitKind::SpellCheckSize });
        }
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        autoreleasepool(|_| {
            let checker = NSSpellChecker::sharedSpellChecker();
            let language = language(&checker, locale).ok_or(MISSING)?;
            let language = NSString::from_str(&language);
            let mut found = Vec::new();
            let mut line_start = 0;
            // Line by line: the spell service gets the whole string again for every finding.
            for line in text.split_inclusive('\n') {
                autoreleasepool(|_| {
                    for (range, suggestions) in findings(&checker, line, &language) {
                        let Some(word) = line.get(range.clone()) else { continue };
                        let tier = tier(word, &suggestions);
                        let span = TextSpan { start: line_start + range.start, end: line_start + range.end };
                        found.push(SpellDiagnostic { span, tier, suggestions });
                    }
                });
                line_start += line.len();
            }
            Ok(found)
        })
    }
}

/// The name macOS gives the dictionary of `locale`.
fn language(checker: &NSSpellChecker, locale: &str) -> Option<String> {
    let available: Vec<String> = checker.availableLanguages().iter().map(|l| l.to_string()).collect();
    pick_language(&available, locale)
}

/// `locale` itself (`vi-VN` or `vi_VN`), else its language alone (`vi`).
fn pick_language(available: &[String], locale: &str) -> Option<String> {
    let same = |a: &str, b: &str| a.replace('_', "-").eq_ignore_ascii_case(&b.replace('_', "-"));
    let primary = locale.split(['-', '_']).next().filter(|p| !p.is_empty())?;
    [locale, primary].iter().find_map(|want| available.iter().find(|have| same(have, want)).cloned())
}

/// The misspelled words of `line` (byte ranges), each with its suggestions, best first.
fn findings(checker: &NSSpellChecker, line: &str, language: &NSString) -> Vec<(Range<usize>, Vec<String>)> {
    let mut out = Vec::new();
    if line.trim().is_empty() {
        return out;
    }
    let string = NSString::from_str(line);
    let mut from = 0;
    while from < string.length() {
        let Ok(offset) = isize::try_from(from) else { break };
        // SAFETY: `offset` is inside the string; a null word count is allowed (not wanted).
        let range = unsafe {
            checker.checkSpellingOfString_startingAt_language_wrap_inSpellDocumentWithTag_wordCount(
                &string,
                offset,
                Some(language),
                false,
                NO_DOCUMENT,
                std::ptr::null_mut(),
            )
        };
        // Nothing more is an empty range; the start check only keeps the loop moving forward.
        if range.length == 0 || range.location < from {
            break;
        }
        let Some(end) = range.location.checked_add(range.length) else { break };
        let suggestions = checker
            .guessesForWordRange_inString_language_inSpellDocumentWithTag(range, &string, Some(language), NO_DOCUMENT)
            .map(|words| words.iter().take(MAX_SUGGESTIONS).map(|w| w.to_string()).collect())
            .unwrap_or_default();
        if let (Some(first), Some(last)) = (byte_offset(line, range.location), byte_offset(line, end)) {
            out.push((first..last, suggestions));
        }
        from = end;
    }
    out
}

/// The byte offset of the UTF-16 index `index16` in `text`; `None` inside a surrogate pair or past
/// the end.
fn byte_offset(text: &str, index16: usize) -> Option<usize> {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units == index16 {
            return Some(byte);
        }
        if units > index16 {
            return None;
        }
        units += c.len_utf16();
    }
    (units == index16).then_some(text.len())
}

/// A finding whose best suggestion differs only in tone marks or diacritics is
/// [`SpellTier::ToneDiacritic`]; anything else is a [`SpellTier::Typo`].
fn tier(word: &str, suggestions: &[String]) -> SpellTier {
    match suggestions.first() {
        Some(best) if fold(best) == fold(word) && best != word => SpellTier::ToneDiacritic,
        _ => SpellTier::Typo,
    }
}

/// `s` in lower case without diacritics: Vietnamese ones all decompose into U+0300..U+036F.
fn fold(s: &str) -> String {
    NSString::from_str(&s.to_lowercase())
        .decomposedStringWithCanonicalMapping()
        .to_string()
        .chars()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(|c| if c == 'đ' { 'd' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn utf16_indices_map_to_utf8_byte_offsets() {
        let text = "Tôi viêt 😀 thư";
        assert_eq!(byte_offset(text, 0), Some(0));
        assert_eq!(byte_offset(text, 4), Some("Tôi ".len()));
        // The emoji is two UTF-16 units: its middle is not a character boundary.
        let emoji16 = "Tôi viêt ".encode_utf16().count();
        assert_eq!(byte_offset(text, emoji16 + 1), None);
        assert_eq!(byte_offset(text, emoji16 + 2), Some("Tôi viêt 😀".len()));
        let all = text.encode_utf16().count();
        assert_eq!(byte_offset(text, all), Some(text.len()));
        assert_eq!(byte_offset(text, all + 1), None);
    }

    #[test]
    fn a_missing_tone_mark_is_told_apart_from_a_typo() {
        assert_eq!(tier("viêt", &["viết".into()]), SpellTier::ToneDiacritic);
        assert_eq!(tier("Dong", &["Đông".into()]), SpellTier::ToneDiacritic);
        assert_eq!(tier("tiêngs", &["tiếng".into()]), SpellTier::Typo);
        assert_eq!(tier("abc", &[]), SpellTier::Typo);
    }

    #[test]
    fn the_dictionary_is_matched_by_locale_then_by_language() {
        let have = |list: &[&str]| list.iter().map(|&l| l.to_owned()).collect::<Vec<_>>();
        assert_eq!(pick_language(&have(&["en", "vi"]), "vi-VN").as_deref(), Some("vi"));
        assert_eq!(pick_language(&have(&["vi", "vi_VN"]), "vi-VN").as_deref(), Some("vi_VN"));
        assert_eq!(pick_language(&have(&["en", "en_GB"]), "vi-VN"), None);
        assert_eq!(pick_language(&have(&["en"]), ""), None);
    }

    #[test]
    fn long_text_is_refused_and_blank_text_needs_no_dictionary() {
        let long = "a".repeat(MAX_TEXT + 1);
        let limit = ErrorCode::LimitExceeded { limit: LimitKind::SpellCheckSize };
        assert_eq!(MacSpellChecker.check(&long, "vi-VN"), Err(limit));
        assert_eq!(MacSpellChecker.check(" \n", "qaa"), Ok(Vec::new()));
        assert_eq!(MacSpellChecker.check("abc", "qaa"), Err(MISSING));
    }

    /// Off the main thread, with the main thread blocked, as every test runs.
    #[test]
    fn macos_finds_an_english_typo_on_any_line() {
        if !MacSpellChecker::supports("en") {
            println!("no English dictionary on this machine");
            return;
        }
        let text = "All good here 😀.\nI will recieve it.\n";
        let found = MacSpellChecker.check(text, "en").unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(&text[found[0].span.start..found[0].span.end], "recieve");
        assert!(found[0].suggestions.iter().any(|s| s == "receive"), "{found:?}");
        assert!(found[0].suggestions.len() <= MAX_SUGGESTIONS);
    }

    /// Checks Vietnamese where macOS has its dictionary; elsewhere the refusal.
    #[test]
    fn macos_finds_vietnamese_typos_when_the_language_is_available() {
        if !MacSpellChecker::supports("vi-VN") {
            println!("no Vietnamese dictionary on this machine");
            assert_eq!(MacSpellChecker.check("Tôi viêt thư", "vi-VN"), Err(MISSING));
            return;
        }
        let text = "Xin chào\nTôi viết thư bằng tiêngsx Việt";
        let found = MacSpellChecker.check(text, "vi-VN").unwrap();
        println!("{found:?}");
        let words: Vec<&str> = found.iter().map(|d| &text[d.span.start..d.span.end]).collect();
        assert!(words.contains(&"tiêngsx"), "{words:?}");
        assert!(!words.contains(&"chào"), "{words:?}");
    }
}
